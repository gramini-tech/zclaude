//! The folder that cdeck has in the owner's Google Drive, which only cdeck sees.

use std::time::SystemTime;

use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::google::{Done, Fault, Google, SignIn, away, heard, read};
use crate::model::cipher;
use crate::model::paths::hex;
use crate::model::time::now_ms;

/// Where Drive answers.
pub const GOOGLE: &str = "https://www.googleapis.com";
const FILES: &str = "drive/v3/files";
const UPLOADS: &str = "upload/drive/v3/files";
const SPACE: &str = "appDataFolder";

pub struct Drive {
    pub google: Google,
    api: String,
}

/// The answer, or `None` where it has `status`, which is one too.
async fn unless(status: StatusCode, answer: Response) -> Done<Option<Response>> {
    if answer.status() == status {
        return Ok(None);
    }
    heard(answer).await.map(Some)
}

/// When something happened, as Drive writes it.
fn time_of(text: &str) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    Some(at.timestamp_millis())
}

/// What the clock at Google says.
fn clock_of(answer: &Response) -> Option<i64> {
    let date = answer.headers().get(http::header::DATE)?.to_str().ok()?;
    let at = httpdate::parse_http_date(date).ok()?;
    let since = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

impl Drive {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn new(is: SignIn, api: &str) -> Done<Self> {
        Ok(Self {
            google: Google::new(is)?,
            api: api.to_owned(),
        })
    }

    fn at(&self, of: &str, more: &str) -> String {
        format!("{}/{of}{more}", self.api)
    }

    /// Names for files that nobody has made yet.
    ///
    /// # Errors
    ///
    /// Drive gave none.
    pub async fn fresh(&self, count: usize) -> Done<Vec<String>> {
        #[derive(Deserialize)]
        struct Ids {
            ids: Vec<String>,
        }
        let query = format!("/generateIds?count={count}&space={SPACE}&type=files");
        let at = self.at(FILES, &query);
        let answer = self.google.ask(|http| http.get(&at)).await?;
        Ok(read::<Ids>(heard(answer).await?).await?.ids)
    }

    /// Make the file `id`; `false`: there is one already.
    ///
    /// # Errors
    ///
    /// Drive did not say either.
    pub async fn make(&self, id: &str, name: &str, text: &str) -> Done<bool> {
        let odd = cipher::random::<8>().map_err(|why| Fault::Away(why.to_string()))?;
        let mark = format!("cdeck{}", hex(&odd));
        let about = json!({ "id": id, "name": name, "parents": [SPACE] });
        let kind = "content-type: application/json; charset=utf-8";
        let body = format!(
            "--{mark}\r\n{kind}\r\n\r\n{about}\r\n--{mark}\r\n{kind}\r\n\r\n{text}\r\n--{mark}--\r\n"
        );
        let at = self.at(UPLOADS, "?uploadType=multipart&fields=id");
        let kind = format!("multipart/related; boundary={mark}");
        let asked = |http: &Client| {
            let asked = http.post(&at).header("content-type", &kind);
            asked.body(body.clone())
        };
        let answer = self.google.ask(asked).await?;
        Ok(unless(StatusCode::CONFLICT, answer).await?.is_some())
    }

    /// What is in the file `id`; `None`: there is none.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn read(&self, id: &str) -> Done<Option<String>> {
        let at = self.at(FILES, &format!("/{id}?alt=media"));
        let answer = self.google.ask(|http| http.get(&at)).await?;
        match unless(StatusCode::NOT_FOUND, answer).await? {
            Some(answer) => answer.text().await.map(Some).map_err(away),
            None => Ok(None),
        }
    }

    /// How long ago the file `id` was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn age_ms(&self, id: &str) -> Done<Option<i64>> {
        let at = self.at(FILES, &format!("/{id}?fields=createdTime"));
        let answer = self.google.ask(|http| http.get(&at)).await?;
        let Some(answer) = unless(StatusCode::NOT_FOUND, answer).await? else {
            return Ok(None);
        };
        let now = clock_of(&answer).unwrap_or_else(now_ms);
        let about: Value = read(answer).await?;
        let made = about.get("createdTime").and_then(Value::as_str);
        Ok(made.and_then(time_of).map(|made| now - made))
    }

    /// Write `text` over what is in the file `id`.
    ///
    /// # Errors
    ///
    /// It was not written.
    pub async fn write(&self, id: &str, text: &str) -> Done<()> {
        let at = self.at(UPLOADS, &format!("/{id}?uploadType=media"));
        let asked = |http: &Client| {
            let asked = http.patch(&at).header("content-type", "application/json");
            asked.body(text.to_owned())
        };
        heard(self.google.ask(asked).await?).await.map(|_| ())
    }

    /// The files that are called `name`, the oldest first.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn named(&self, name: &str) -> Done<Vec<String>> {
        #[derive(Deserialize)]
        struct Files {
            files: Vec<File>,
        }
        #[derive(Deserialize)]
        struct File {
            id: String,
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("spaces", SPACE)
            .append_pair("orderBy", "createdTime")
            .append_pair("fields", "files(id)")
            .append_pair("q", &format!("name = '{name}'"))
            .finish();
        let at = self.at(FILES, &format!("?{query}"));
        let answer = self.google.ask(|http| http.get(&at)).await?;
        let found: Files = read(heard(answer).await?).await?;
        Ok(found.files.into_iter().map(|file| file.id).collect())
    }

    /// Take the file `id` away. One that is gone is as good.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn remove(&self, id: &str) -> Done<()> {
        let at = self.at(FILES, &format!("/{id}"));
        let answer = self.google.ask(|http| http.delete(&at)).await?;
        let gone = unless(StatusCode::NOT_FOUND, answer).await?;
        drop(gone);
        Ok(())
    }
}
