//! Asking Google with a lasting sign-in of the owner's: whoever holds one gets a token that is good for an
//! hour. What the fleet's two places have in common stands here.

use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::time::now_ms;
use crate::model::{logger, web};

const CONNECT: Duration = Duration::from_secs(8);
const CALL: Duration = Duration::from_secs(60);
/// A token is replaced this long before it ends.
const SOON_MS: i64 = 60_000;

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
    #[serde(default = "Program::ends")]
    pub revoke_uri: String,
}

impl Program {
    fn asks() -> String {
        "https://accounts.google.com/o/oauth2/v2/auth".to_owned()
    }

    fn gives() -> String {
        "https://oauth2.googleapis.com/token".to_owned()
    }

    fn ends() -> String {
        "https://oauth2.googleapis.com/revoke".to_owned()
    }

    /// The one that goes by `client_id`, where Google itself answers it.
    #[must_use]
    pub fn of(client_id: &str, client_secret: &str) -> Self {
        Self {
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            auth_uri: Self::asks(),
            token_uri: Self::gives(),
            revoke_uri: Self::ends(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("Google is not reached ({0})")]
    Away(String),
    /// The free amount of the day or of the account is used up, or what is paid for.
    #[error("Google takes no more for now ({0})")]
    Full(String),
    /// Somebody signed in after this one to shut out a machine, or the address is not on the page's list.
    #[error("this sign-in to Google does not count any more ({0})")]
    Out(String),
    /// What lies there is not what a machine of the fleet wrote.
    #[error("what lies there is not read: {0}")]
    Odd(String),
    #[error("Google refused: {0}")]
    Refused(String),
    #[error("the sign-in to Google has ended ({0})")]
    Ended(String),
}

impl Fault {
    /// Whether the place is there and serves no machine of the fleet, this one no less than any other.
    /// One that nobody reaches, and one that refuses this machine alone, may serve the others.
    #[must_use]
    pub const fn is_for_all(&self) -> bool {
        match self {
            Self::Full(_) | Self::Odd(_) | Self::Refused(_) | Self::Ended(_) => true,
            Self::Away(_) | Self::Out(_) => false,
        }
    }

    /// Neither a file to write over, nor a place to write into.
    pub(super) fn missing() -> Self {
        Self::Refused("what was to be changed is not there".to_owned())
    }
}

pub(crate) type Done<T> = Result<T, Fault>;

/// What Google says of a refusal, in any of its answers.
pub(super) struct Why {
    pub(super) status: String,
    pub(super) message: String,
    /// The limit that was reached, as Drive says it.
    pub(super) limit: String,
    /// The project itself is not served, whoever asks.
    pub(super) is_of_the_project: bool,
}

impl Why {
    fn of(text: &str) -> Self {
        let said: Value = serde_json::from_str(text).unwrap_or_default();
        let first = said.get(0).unwrap_or(&said);
        let at = |path: &str| first.pointer(path).and_then(Value::as_str);
        let details = first.pointer("/error/details").and_then(Value::as_array);
        let mut details = details.into_iter().flatten();
        // Who gives tokens says it in two words beside each other, every other part in one object.
        let status = at("/error/status").or_else(|| at("/error"));
        let message = at("/error/message").or_else(|| at("/error_description"));
        let cut = || text.chars().take(200).collect();
        Self {
            status: status.unwrap_or_default().to_owned(),
            message: message.or(status).map_or_else(cut, ToOwned::to_owned),
            limit: at("/error/errors/0/reason").unwrap_or_default().to_owned(),
            is_of_the_project: details.any(|one| one.get("reason").is_some()),
        }
    }

    /// The fault, where no one place says more of it.
    pub(super) fn fault(self, status: StatusCode) -> Fault {
        let why = self.message;
        match status {
            StatusCode::TOO_MANY_REQUESTS => Fault::Full(why),
            _ if status.is_server_error() => Fault::Away(why),
            _ => Fault::Refused(format!("{}: {why}", status.as_u16())),
        }
    }
}

/// What became of a request.
pub(super) enum Heard {
    Well(Response),
    /// There is nothing of that name.
    Nothing,
    /// There is one already.
    Taken,
}

/// The answer, where it is a good one; else its status, with what it says.
pub(super) async fn judged(answer: Response) -> Result<Response, (StatusCode, Why)> {
    let status = answer.status();
    if status.is_success() {
        return Ok(answer);
    }
    let why = Why::of(&answer.text().await.unwrap_or_default());
    Err((status, why))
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

/// What the clock at Google says, or this machine's where it says nothing.
pub(super) fn clock_of(answer: &Response) -> i64 {
    let date = answer.headers().get(http::header::DATE);
    let at = date.and_then(|date| httpdate::parse_http_date(date.to_str().ok()?).ok());
    let since = at.and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
    let since = since.and_then(|since| i64::try_from(since.as_millis()).ok());
    since.unwrap_or_else(now_ms)
}

/// The way there, for requests of any kind.
pub(super) fn client() -> Done<Client> {
    let http = web::client().connect_timeout(CONNECT).timeout(CALL).build();
    http.map_err(away)
}

/// `pairs` as a form is sent.
pub(super) fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// How a lasting sign-in becomes a token.
pub(super) struct Renewal {
    pub(super) at: String,
    pub(super) form: String,
    /// The part of the answer that is the token.
    pub(super) token: &'static str,
    /// What a refusal begins with after which the sign-in will never be good again.
    pub(super) over: &'static [&'static str],
}

/// Whoever is signed in, with a token that lasts for some requests.
pub struct Signed {
    pub(super) http: Client,
    renewal: Renewal,
    /// The token, and when it ends.
    token: std::sync::Mutex<Option<(String, i64)>>,
    has_ended: AtomicBool,
}

/// How many seconds a token is good for, which some say as a number and some as text.
fn lasts(answer: &Value) -> i64 {
    let said = answer.get("expires_in");
    let number = said.and_then(Value::as_i64);
    let text = || said?.as_str()?.parse().ok();
    number.or_else(text).unwrap_or(0)
}

impl Signed {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub(super) fn with(renewal: Renewal) -> Done<Self> {
        Ok(Self {
            http: client()?,
            renewal,
            token: std::sync::Mutex::default(),
            has_ended: AtomicBool::new(false),
        })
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
        let answer = self.renewed().await?;
        let token = answer.get(self.renewal.token).and_then(Value::as_str);
        let token = token.ok_or_else(|| Fault::Odd("no token came".to_owned()))?;
        logger::keep_out(token);
        *self.held() = Some((token.to_owned(), from + 1000 * lasts(&answer)));
        Ok(token.to_owned())
    }

    async fn renewed(&self) -> Done<Value> {
        let Renewal { at, form, over, .. } = &self.renewal;
        let asked = self.http.post(at);
        let asked = asked.header("content-type", "application/x-www-form-urlencoded");
        let answer = asked.body(form.clone()).send().await.map_err(away)?;
        match judged(answer).await {
            Ok(answer) => read(answer).await,
            Err((StatusCode::BAD_REQUEST, why)) => {
                let is = |one: &&str| why.status == *one || why.message.starts_with(one);
                if over.iter().any(is) {
                    self.has_ended.store(true, Ordering::Relaxed);
                }
                Err(Fault::Ended(why.message))
            }
            Err((status, why)) => Err(why.fault(status)),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_read_as_each_part_of_google_says_it() {
        let token = Why::of(r#"{"error":"invalid_grant","error_description":"Bad Request"}"#);
        assert_eq!(
            (&*token.status, &*token.message),
            ("invalid_grant", "Bad Request")
        );
        let limit = Why::of(
            r#"{"error":{"code":403,"message":"No room.","errors":[{"reason":"storageQuotaExceeded"}]}}"#,
        );
        assert_eq!(
            (&*limit.limit, &*limit.message),
            ("storageQuotaExceeded", "No room.")
        );
        let listed = Why::of(r#"[{"error":{"status":"ABORTED","message":"Again."}}]"#);
        assert_eq!(listed.status, "ABORTED");
        assert_eq!(Why::of("<html>").message, "<html>");
    }

    #[test]
    fn a_token_lasts_as_long_as_it_is_said_in_either_way() {
        let said = |lasts_for: Value| lasts(&serde_json::json!({ "expires_in": lasts_for }));
        assert_eq!((said(3600.into()), said("3600".into())), (3600, 3600));
        assert_eq!(said(Value::Null), 0);
    }
}
