//! The owner's sign-in to the project of their browser deck at Google, and asking there with it.

use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::time::now_ms;
use crate::model::{jwt, logger, web};

const CONNECT: Duration = Duration::from_secs(8);
const CALL: Duration = Duration::from_secs(60);
/// A token is replaced this long before it ends.
const SOON_MS: i64 = 60_000;
/// What Google says of a sign-in that will never be good again.
const OVER: [&str; 4] = [
    "TOKEN_EXPIRED",
    "USER_DISABLED",
    "USER_NOT_FOUND",
    "INVALID_REFRESH_TOKEN",
];

/// The program that Google knows cdeck as, and where it answers it. Google does not count the
/// secret of a program that runs on its user's machine as one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub client_id: String,
    pub client_secret: String,
    #[serde(default = "Program::asks")]
    pub auth_uri: String,
    #[serde(default = "Program::gives")]
    pub token_uri: String,
}

impl Program {
    fn asks() -> String {
        "https://accounts.google.com/o/oauth2/v2/auth".to_owned()
    }

    fn gives() -> String {
        "https://oauth2.googleapis.com/token".to_owned()
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("Firestore is not reached ({0})")]
    Away(String),
    /// The free amount of the day is used up, or what is paid for.
    #[error("Firestore takes no more for now ({0})")]
    Full(String),
    /// Somebody signed in after this one to shut out a machine, or the address is not on the page's list.
    #[error("this sign-in to Google does not count any more ({0})")]
    Out(String),
    /// What lies there is not what a machine of the fleet wrote.
    #[error("what lies in Firestore is not read: {0}")]
    Odd(String),
    #[error("Firestore refused: {0}")]
    Refused(String),
    #[error("the sign-in to Google has ended ({0})")]
    Ended(String),
}

impl Fault {
    /// Whether the store is there and serves no machine of the fleet, this one no less than any other.
    /// One that nobody reaches, and one that refuses this machine alone, may serve the others.
    #[must_use]
    pub const fn is_for_all(&self) -> bool {
        match self {
            Self::Full(_) | Self::Odd(_) | Self::Refused(_) | Self::Ended(_) => true,
            Self::Away(_) | Self::Out(_) => false,
        }
    }
}

pub(crate) type Done<T> = Result<T, Fault>;

#[derive(Deserialize)]
struct Token {
    id_token: String,
    /// Seconds, as text.
    expires_in: String,
}

/// What Google says of a refusal, in any of its answers.
struct Why {
    status: String,
    message: String,
    /// The project itself is not served, whoever asks.
    is_of_the_project: bool,
}

impl Why {
    fn of(text: &str) -> Self {
        let said: Value = serde_json::from_str(text).unwrap_or_default();
        let first = said.get(0).unwrap_or(&said);
        let part = |name: &str| {
            let part = first.pointer(&format!("/error/{name}"));
            part.and_then(Value::as_str).unwrap_or_default().to_owned()
        };
        let details = first.pointer("/error/details").and_then(Value::as_array);
        let mut details = details.into_iter().flatten();
        let cut = || text.chars().take(200).collect();
        let message = part("message");
        Self {
            status: part("status"),
            message: if message.is_empty() { cut() } else { message },
            is_of_the_project: details.any(|one| one.get("reason").is_some()),
        }
    }
}

pub(super) fn away(why: reqwest::Error) -> Fault {
    let why = why.without_url();
    let cause = std::error::Error::source(&why).map(ToString::to_string);
    Fault::Away(cause.unwrap_or_else(|| why.to_string()))
}

pub(super) async fn read<T: serde::de::DeserializeOwned>(answer: Response) -> Done<T> {
    let bytes = answer.bytes().await.map_err(away)?;
    serde_json::from_slice(&bytes).map_err(|why| Fault::Odd(why.to_string()))
}

/// What became of a request.
pub(super) enum Heard {
    Well(Response),
    /// There is no such document.
    Nothing,
    /// There is one already.
    Taken,
}

/// The answer, unless it is a refusal that nobody who asks can do anything with.
pub(super) async fn heard(answer: Response) -> Done<Heard> {
    let status = answer.status();
    if status.is_success() {
        return Ok(Heard::Well(answer));
    }
    let said = Why::of(&answer.text().await.unwrap_or_default());
    let why = said.message;
    match (status, &*said.status) {
        (StatusCode::NOT_FOUND, _) => Ok(Heard::Nothing),
        (_, "ALREADY_EXISTS") => Ok(Heard::Taken),
        (StatusCode::TOO_MANY_REQUESTS, _) => Err(Fault::Full(why)),
        (StatusCode::FORBIDDEN, _) if !said.is_of_the_project => Err(Fault::Out(why)),
        // Two wrote at once, and neither is refused for good.
        (_, "ABORTED") => Err(Fault::Away(why)),
        _ if status.is_server_error() => Err(Fault::Away(why)),
        _ => Err(Fault::Refused(format!("{}: {why}", status.as_u16()))),
    }
}

/// The way there, with a token that lasts for some requests.
pub struct Account {
    http: Client,
    is: SignIn,
    /// The token, and when it ends.
    token: std::sync::Mutex<Option<(String, i64)>>,
    has_ended: AtomicBool,
}

impl Account {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn new(is: SignIn) -> Done<Self> {
        let http = web::client().connect_timeout(CONNECT).timeout(CALL).build();
        Ok(Self {
            http: http.map_err(away)?,
            is,
            token: std::sync::Mutex::default(),
            has_ended: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub const fn sign_in(&self) -> &SignIn {
        &self.is
    }

    /// Whether Google said that nobody is signed in with it any more, and took no token since: that
    /// holds for every machine.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.has_ended.load(Ordering::Relaxed)
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<(String, i64)>> {
        self.token.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What shows who asks, for an hour at most: the one that is held, unless it ends soon or is the one
    /// that was `refused`.
    ///
    /// # Errors
    ///
    /// Google gave none.
    pub async fn token(&self, refused: Option<&str>) -> Done<String> {
        let held = self.held().clone();
        let is_good = |(token, until): &(String, i64)| {
            refused != Some(token.as_str()) && now_ms() < until - SOON_MS
        };
        if let Some((token, _)) = held.filter(is_good) {
            return Ok(token);
        }
        let from = now_ms();
        let token = self.renewed().await?;
        logger::keep_out(&token.id_token);
        let lasts = token.expires_in.parse().unwrap_or(0);
        *self.held() = Some((token.id_token.clone(), from + 1000 * lasts));
        Ok(token.id_token)
    }

    async fn renewed(&self) -> Done<Token> {
        let place = &self.is.place;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", &self.is.refresh_token)
            .finish();
        let at = format!("{}/v1/token?key={}", place.servers.tokens, place.api_key);
        let asked = self.http.post(at);
        let asked = asked.header("content-type", "application/x-www-form-urlencoded");
        let answer = asked.body(form).send().await.map_err(away)?;
        if answer.status() == StatusCode::BAD_REQUEST {
            let why = Why::of(&answer.text().await.map_err(away)?).message;
            if OVER.iter().any(|over| why.starts_with(over)) {
                self.has_ended.store(true, Ordering::Relaxed);
            }
            return Err(Fault::Ended(why));
        }
        match heard(answer).await? {
            Heard::Well(answer) => read(answer).await,
            Heard::Nothing | Heard::Taken => Err(Fault::Odd("no token came".to_owned())),
        }
    }

    /// Ask, once more with a new token where the old one is refused.
    pub(super) async fn ask(
        &self,
        asked: impl Fn(&Client) -> RequestBuilder + Send + Sync,
    ) -> Done<Heard> {
        let token = self.token(None).await?;
        let send = |token: &str| asked(&self.http).bearer_auth(token).send();
        let mut answer = send(&token).await.map_err(away)?;
        if answer.status() == StatusCode::UNAUTHORIZED {
            let newer = self.token(Some(&token)).await?;
            answer = send(&newer).await.map_err(away)?;
        }
        if answer.status() != StatusCode::UNAUTHORIZED {
            self.has_ended.store(false, Ordering::Relaxed);
        }
        heard(answer).await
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

async fn asked_with(place: &Place, id_token: &str) -> Result<Response, reqwest::Error> {
    let proof = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("id_token", id_token)
        .append_pair("providerId", "google.com")
        .finish();
    let body = json!({ "postBody": proof, "requestUri": place.address, "returnSecureToken": true });
    let at = format!(
        "{}/v1/accounts:signInWithIdp?key={}",
        place.servers.accounts, place.api_key
    );
    let http = web::client()
        .connect_timeout(CONNECT)
        .timeout(CALL)
        .build()?;
    http.post(at).json(&body).send().await
}

/// The sign-in that Google gives for `id_token`, with which the owner showed who they are.
///
/// # Errors
///
/// It gave none.
pub async fn sign_in(place: Place, id_token: &str) -> Done<SignIn> {
    let answer = asked_with(&place, id_token).await.map_err(away)?;
    match heard(answer).await? {
        Heard::Well(answer) => read::<Given>(answer).await?.at(place),
        Heard::Nothing | Heard::Taken => Err(Fault::Refused("there is no such sign-in".to_owned())),
    }
}
