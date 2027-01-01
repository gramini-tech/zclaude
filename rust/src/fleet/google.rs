//! The owner's sign-in to Google, and asking there with it.

use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};

use crate::model::time::now_ms;
use crate::model::{logger, web};

const CONNECT: Duration = Duration::from_secs(8);
const CALL: Duration = Duration::from_secs(60);
/// A token is replaced this long before it ends.
const SOON_MS: i64 = 60_000;

/// The program that Google knows cdeck as, and where it answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub client_id: String,
    pub client_secret: String,
    pub auth_uri: String,
    pub token_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_uri: Option<String>,
}

/// The owner's sign-in to Google, as the store has it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    pub refresh_token: String,
    pub client: Program,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("Google Drive is not reached ({0})")]
    Away(String),
    #[error("Google Drive refused: {0}")]
    Refused(String),
    #[error("the sign-in to Google has ended ({0})")]
    Ended(String),
}

pub(super) type Done<T> = Result<T, Fault>;

#[derive(Deserialize)]
struct Token {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
    error_description: Option<String>,
}

/// The way to Google, with a token that lasts for some requests.
pub struct Google {
    http: Client,
    is: SignIn,
    /// The token, and when it ends.
    token: std::sync::Mutex<Option<(String, i64)>>,
    has_ended: AtomicBool,
}

pub(super) fn away(why: reqwest::Error) -> Fault {
    let why = why.without_url();
    let cause = std::error::Error::source(&why).map(ToString::to_string);
    Fault::Away(cause.unwrap_or_else(|| why.to_string()))
}

pub(super) async fn read<T: serde::de::DeserializeOwned>(answer: Response) -> Done<T> {
    let text = answer.text().await.map_err(away)?;
    serde_json::from_str(&text).map_err(|why| Fault::Refused(format!("its answer is odd: {why}")))
}

/// The answer, unless it is a refusal that nobody who asks can do anything with.
pub(super) async fn heard(answer: Response) -> Done<Response> {
    let status = answer.status();
    if status.is_success() {
        return Ok(answer);
    }
    let text = answer.text().await.unwrap_or_default();
    let said: String = text.chars().take(200).collect();
    let is_too_much = status == StatusCode::TOO_MANY_REQUESTS || text.contains("ateLimitExceeded");
    let why = format!("{}: {said}", status.as_u16());
    Err(if status.is_server_error() || is_too_much {
        Fault::Away(why)
    } else {
        Fault::Refused(why)
    })
}

impl Google {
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

    /// The token that is held, unless it ends soon or is the one that was `refused`.
    async fn token(&self, refused: Option<&str>) -> Done<String> {
        let held = self.held().clone();
        let is_good = |(token, until): &(String, i64)| {
            refused != Some(token.as_str()) && now_ms() < until - SOON_MS
        };
        if let Some((token, _)) = held.filter(is_good) {
            return Ok(token);
        }
        let from = now_ms();
        let token = self.renewed().await?;
        logger::keep_out(&token.access_token);
        let until = from + token.expires_in * 1000;
        *self.held() = Some((token.access_token.clone(), until));
        Ok(token.access_token)
    }

    async fn renewed(&self) -> Done<Token> {
        let program = &self.is.client;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &program.client_id)
            .append_pair("client_secret", &program.client_secret)
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", &self.is.refresh_token)
            .finish();
        let asked = self.http.post(&program.token_uri);
        let asked = asked.header("content-type", "application/x-www-form-urlencoded");
        let answer = asked.body(form).send().await.map_err(away)?;
        if answer.status().is_client_error() {
            let refusal: Refusal = read(answer).await?;
            if refusal.error == "invalid_grant" {
                self.has_ended.store(true, Ordering::Relaxed);
            }
            let why = refusal.error_description.unwrap_or(refusal.error);
            return Err(Fault::Ended(why));
        }
        read(heard(answer).await?).await
    }

    /// Ask, once more with a new token where the old one is refused.
    pub(super) async fn ask(
        &self,
        asked: impl Fn(&Client) -> RequestBuilder + Send + Sync,
    ) -> Done<Response> {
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
        Ok(answer)
    }
}
