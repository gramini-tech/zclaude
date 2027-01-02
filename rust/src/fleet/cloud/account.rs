//! The owner's sign-in to the project of their browser deck at Google, and asking there with it.

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::fleet::google::{
    Done, Fault, Heard, Program, Renewal, Signed, away, client, form, judged, read,
};
use crate::model::jwt;

/// What Google says of a sign-in that will never be good again.
const OVER: [&str; 4] = [
    "TOKEN_EXPIRED",
    "USER_DISABLED",
    "USER_NOT_FOUND",
    "INVALID_REFRESH_TOKEN",
];

/// Where each part of Google answers; the page names others where it has its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Servers {
    pub store: String,
    pub accounts: String,
    pub tokens: String,
}

impl Default for Servers {
    fn default() -> Self {
        Self {
            store: "https://firestore.googleapis.com".to_owned(),
            accounts: "https://identitytoolkit.googleapis.com".to_owned(),
            tokens: "https://securetoken.googleapis.com".to_owned(),
        }
    }
}

/// What the browser deck at an address says of itself, in its `cdeck.json`. Nothing of it is secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub address: String,
    pub project: String,
    pub api_key: String,
    pub client: Program,
    #[serde(default)]
    pub servers: Servers,
}

/// The owner's sign-in, as the store has it. Any number of machines may use it at once.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    pub place: Place,
    pub uid: String,
    pub email: String,
    /// When they signed in, in seconds, by the clock at Google.
    pub at: u64,
    pub refresh_token: String,
}

/// The answer, unless it is a refusal that nobody who asks can do anything with.
async fn heard(answer: Response) -> Done<Heard> {
    let (status, why) = match judged(answer).await {
        Ok(answer) => return Ok(Heard::Well(answer)),
        Err(refused) => refused,
    };
    match (status, &*why.status) {
        (StatusCode::NOT_FOUND, _) => Ok(Heard::Nothing),
        (_, "ALREADY_EXISTS") => Ok(Heard::Taken),
        (StatusCode::FORBIDDEN, _) if !why.is_of_the_project => Err(Fault::Out(why.message)),
        // Two wrote at once, and neither is refused for good.
        (_, "ABORTED") => Err(Fault::Away(why.message)),
        _ => Err(why.fault(status)),
    }
}

/// The way there.
pub struct Account {
    pub signed: Signed,
    is: SignIn,
}

impl Account {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn new(is: SignIn) -> Done<Self> {
        let place = &is.place;
        let signed = Signed::with(Renewal {
            at: format!("{}/v1/token?key={}", place.servers.tokens, place.api_key),
            form: form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &is.refresh_token),
            ]),
            token: "id_token",
            over: &OVER,
        })?;
        Ok(Self { signed, is })
    }

    #[must_use]
    pub const fn sign_in(&self) -> &SignIn {
        &self.is
    }

    pub(super) async fn ask(
        &self,
        asked: impl Fn(&Client) -> RequestBuilder + Send + Sync,
    ) -> Done<Heard> {
        heard(self.signed.ask(asked).await?).await
    }
}

/// What Firebase gives for a sign-in at Google.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    local_id: String,
    id_token: String,
    refresh_token: String,
    #[serde(default)]
    email: String,
}

impl Given {
    fn at(self, place: Place) -> Done<SignIn> {
        let says = jwt::payload(&self.id_token);
        let at = says.and_then(|says| says.get("auth_time")?.as_u64());
        Ok(SignIn {
            place,
            uid: self.local_id,
            email: self.email,
            at: at.ok_or_else(|| Fault::Odd("a sign-in without its time".to_owned()))?,
            refresh_token: self.refresh_token,
        })
    }
}

async fn asked_with(place: &Place, id_token: &str) -> Done<Response> {
    let proof = form(&[("id_token", id_token), ("providerId", "google.com")]);
    let body = json!({ "postBody": proof, "requestUri": place.address, "returnSecureToken": true });
    let at = format!(
        "{}/v1/accounts:signInWithIdp?key={}",
        place.servers.accounts, place.api_key
    );
    let asked = client()?.post(at).json(&body).send();
    asked.await.map_err(away)
}

/// The sign-in that Google gives for `id_token`, with which the owner showed who they are.
///
/// # Errors
///
/// It gave none.
pub async fn sign_in(place: Place, id_token: &str) -> Done<SignIn> {
    let answer = asked_with(&place, id_token).await?;
    match heard(answer).await? {
        Heard::Well(answer) => read::<Given>(answer).await?.at(place),
        Heard::Nothing | Heard::Taken => Err(Fault::Refused("there is no such sign-in".to_owned())),
    }
}
