//! Asking Firestore for documents, and changing several at once.

use std::time::SystemTime;

use reqwest::Response;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::account::{Account, Done, Fault, Heard, read};
use super::document::Document;
use crate::model::time::now_ms;

/// What the clock at Google says.
fn clock_of(answer: &Response) -> Option<i64> {
    let date = answer.headers().get(http::header::DATE)?.to_str().ok()?;
    let at = httpdate::parse_http_date(date).ok()?;
    let since = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

impl Account {
    /// The path of all documents, for the store's own use.
    fn documents(&self) -> String {
        let project = &self.sign_in().place.project;
        format!("projects/{project}/databases/(default)/documents")
    }

    pub(super) fn person(&self) -> String {
        format!("{}/people/{}", self.documents(), self.sign_in().uid)
    }

    fn at(&self, path: &str) -> String {
        format!("{}/v1/{path}", self.sign_in().place.servers.store)
    }

    /// The document at `path`, and what time it is at Google.
    pub(super) async fn document(&self, path: &str) -> Done<Option<(Document, i64)>> {
        let at = self.at(path);
        match self.ask(|http| http.get(&at)).await? {
            Heard::Well(answer) => {
                let now = clock_of(&answer).unwrap_or_else(now_ms);
                Ok(Some((read(answer).await?, now)))
            }
            Heard::Nothing | Heard::Taken => Ok(None),
        }
    }

    /// What is at `path`; nothing where there is none.
    pub(super) async fn list<T: DeserializeOwned + Default>(&self, path: &str) -> Done<T> {
        let at = self.at(path);
        match self.ask(|http| http.get(&at)).await? {
            Heard::Well(answer) => read(answer).await,
            Heard::Nothing | Heard::Taken => Ok(T::default()),
        }
    }

    /// The same, for a question about what lies in `folder`.
    pub(super) async fn query<T: DeserializeOwned + Default>(
        &self,
        folder: &str,
        asked: &Value,
    ) -> Done<T> {
        let at = self.at(&format!("{folder}:runQuery"));
        let asked = json!({ "structuredQuery": asked });
        match self.ask(|http| http.post(&at).json(&asked)).await? {
            Heard::Well(answer) => read(answer).await,
            Heard::Nothing | Heard::Taken => Ok(T::default()),
        }
    }

    /// Make all of `writes` or none; `false`: one of them is made already.
    pub(super) async fn commit(&self, writes: Vec<Value>) -> Done<bool> {
        let at = self.at(&format!("{}:commit", self.documents()));
        let body = json!({ "writes": writes });
        match self.ask(|http| http.post(&at).json(&body)).await? {
            Heard::Well(_) => Ok(true),
            Heard::Taken => Ok(false),
            Heard::Nothing => Err(missing()),
        }
    }
}

/// Neither a file to write over, nor a store to write into.
pub(super) fn missing() -> Fault {
    Fault::Refused("what was to be changed is not there".to_owned())
}
