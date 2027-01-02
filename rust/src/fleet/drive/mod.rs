//! The folder that cdeck has in the owner's Google Drive, which only cdeck sees, as the place of one fleet's
//! files. Several fleets may lie in it. Drive lets exactly one machine make the file of an id, and gives
//! the ids itself.

mod named;

use bytes::Bytes;
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::google::{
    Done, Fault, Heard, Program, Renewal, Signed, away, clock_of, form, judged, read,
};
use crate::model::cipher;
use crate::model::paths::hex;

const FILES: &str = "drive/v3/files";
const UPLOADS: &str = "upload/drive/v3/files";
const SPACE: &str = "appDataFolder";
const ANY: &str = "application/octet-stream";

/// The program of cdeck that Drive is asked as, and where Drive answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Served {
    #[serde(flatten)]
    pub client: Program,
    #[serde(default = "Served::google")]
    pub api: String,
}

impl Served {
    fn google() -> String {
        "https://www.googleapis.com".to_owned()
    }

    /// `client`, which Google itself serves.
    #[must_use]
    pub fn by_google(client: Program) -> Self {
        let api = Self::google();
        Self { client, api }
    }
}

/// The owner's sign-in to their Drive, as the store has it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    pub refresh_token: String,
    pub client: Program,
    pub email: String,
    #[serde(default = "Served::google")]
    pub api: String,
}

/// The files of one fleet.
pub struct Drive {
    pub signed: Signed,
    is: SignIn,
    fleet: String,
}

/// When something happened, as Drive writes it.
fn time_of(text: &str) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    Some(at.timestamp_millis())
}

/// The answer, unless it is a refusal that nobody who asks can do anything with.
async fn heard(answer: Response) -> Done<Heard> {
    let (status, why) = match judged(answer).await {
        Ok(answer) => return Ok(Heard::Well(answer)),
        Err(refused) => refused,
    };
    match status {
        StatusCode::NOT_FOUND => Ok(Heard::Nothing),
        StatusCode::CONFLICT => Ok(Heard::Taken),
        _ if why.limit == "storageQuotaExceeded" => Err(Fault::Full(why.message)),
        // So many at once, and the next minute it takes them again.
        StatusCode::TOO_MANY_REQUESTS => Err(Fault::Away(why.message)),
        _ if why.limit.ends_with("ateLimitExceeded") => Err(Fault::Away(why.message)),
        _ => Err(why.fault(status)),
    }
}

async fn well(answer: Response) -> Done<Response> {
    match heard(answer).await? {
        Heard::Well(answer) => Ok(answer),
        Heard::Nothing | Heard::Taken => Err(Fault::missing()),
    }
}

impl Drive {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn new(is: SignIn, fleet: String) -> Done<Self> {
        let signed = Signed::with(Renewal {
            at: is.client.token_uri.clone(),
            form: form(&[
                ("client_id", &is.client.client_id),
                ("client_secret", &is.client.client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", &is.refresh_token),
            ]),
            token: "access_token",
            over: &["invalid_grant"],
        })?;
        Ok(Self { signed, is, fleet })
    }

    fn at(&self, of: &str, more: &str) -> String {
        format!("{}/{of}{more}", self.is.api)
    }

    async fn get(&self, more: &str) -> Done<Response> {
        let at = self.at(FILES, more);
        self.signed.ask(|http| http.get(&at)).await
    }

    /// A name for a file that nobody has made yet.
    ///
    /// # Errors
    ///
    /// Drive gave none.
    pub async fn fresh(&self) -> Done<String> {
        #[derive(Deserialize)]
        struct Ids {
            ids: Vec<String>,
        }
        let query = format!("/generateIds?count=1&space={SPACE}&type=files");
        let given: Ids = read(well(self.get(&query).await?).await?).await?;
        let id = given.ids.into_iter().next();
        id.ok_or_else(|| Fault::Odd("no name for a file came".to_owned()))
    }

    /// Make the file `id` with `what` in it; `false`: there is one already.
    ///
    /// # Errors
    ///
    /// Drive did not say either.
    pub async fn make(&self, id: &str, what: &str, bytes: &[u8]) -> Done<bool> {
        let odd = cipher::random::<8>().map_err(|why| Fault::Refused(why.to_string()))?;
        let mark = format!("cdeck{}", hex(&odd));
        let about = json!({ "id": id, "name": self.called(what), "parents": [SPACE] });
        let json = "content-type: application/json; charset=utf-8";
        let head =
            format!("--{mark}\r\n{json}\r\n\r\n{about}\r\n--{mark}\r\ncontent-type: {ANY}\r\n\r\n");
        let end = format!("\r\n--{mark}--\r\n");
        let body = Bytes::from([head.as_bytes(), bytes, end.as_bytes()].concat());
        let at = self.at(UPLOADS, "?uploadType=multipart&fields=id");
        let kind = format!("multipart/related; boundary={mark}");
        let asked = |http: &Client| {
            let asked = http.post(&at).header("content-type", &kind);
            asked.body(body.clone())
        };
        match heard(self.signed.ask(asked).await?).await? {
            Heard::Well(_) => Ok(true),
            Heard::Taken => Ok(false),
            Heard::Nothing => Err(Fault::missing()),
        }
    }

    /// What is in the file `id`; `None`: there is none.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn read(&self, id: &str) -> Done<Option<Vec<u8>>> {
        match heard(self.get(&format!("/{id}?alt=media")).await?).await? {
            Heard::Well(answer) => Ok(Some(answer.bytes().await.map_err(away)?.into())),
            Heard::Nothing | Heard::Taken => Ok(None),
        }
    }

    /// How long ago the file `id` was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn age_ms(&self, id: &str) -> Done<Option<i64>> {
        let answer = self.get(&format!("/{id}?fields=createdTime")).await?;
        let Heard::Well(answer) = heard(answer).await? else {
            return Ok(None);
        };
        let now = clock_of(&answer);
        let about: Value = read(answer).await?;
        let made = about.get("createdTime").and_then(Value::as_str);
        let made = made.and_then(time_of);
        let odd = || Fault::Odd("a file without its time".to_owned());
        made.map(|made| Some(now - made)).ok_or_else(odd)
    }

    /// Write `bytes` over what is in the file `id`.
    ///
    /// # Errors
    ///
    /// It was not written; what was before still is there.
    pub async fn write(&self, id: &str, bytes: Vec<u8>) -> Done<()> {
        let bytes = Bytes::from(bytes);
        let at = self.at(UPLOADS, &format!("/{id}?uploadType=media"));
        let asked = |http: &Client| {
            let asked = http.patch(&at).header("content-type", ANY);
            asked.body(bytes.clone())
        };
        well(self.signed.ask(asked).await?).await.map(drop)
    }

    /// Take the file `id` away. One that is gone is as good.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn remove(&self, id: &str) -> Done<()> {
        let at = self.at(FILES, &format!("/{id}"));
        let answer = self.signed.ask(|http| http.delete(&at)).await?;
        heard(answer).await.map(drop)
    }

    /// End the sign-in at Google, wherever a copy of it is. One that has ended already is as good.
    ///
    /// # Errors
    ///
    /// Google was not told.
    pub async fn ends(&self) -> Done<()> {
        let asked = self.signed.http.post(&self.is.client.revoke_uri);
        let asked = asked.header("content-type", "application/x-www-form-urlencoded");
        let asked = asked.body(form(&[("token", &self.is.refresh_token)]));
        match judged(asked.send().await.map_err(away)?).await {
            Ok(_) | Err((StatusCode::BAD_REQUEST, _)) => Ok(()),
            Err((status, why)) => Err(why.fault(status)),
        }
    }
}
