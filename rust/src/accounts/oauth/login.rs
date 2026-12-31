//! A [`Login`] is what one sign-in leaves: the tokens, the client they were issued to,
//! the account and the API they belong to, and when they stop working. One refresher keeps
//! it alive, the daemon's renewal, by the one request that [`refresh`] makes. Nothing here starts
//! a thread, and nothing reads another program's credential file.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::claude::Claude;
use super::dpop::{self, Key};
use super::http::{self, Body, CALL, Reply, Request};
use super::refusal::Refusal;
use super::{Fault, Refresh, Row, Wants, row};

/// How long an access token lives when the company does not say.
pub(super) const DEFAULT_TOKEN_SECS: u64 = 3600;
/// A token this close to its expiry is refreshed.
pub const SOON_MS: i64 = 5 * 60_000;
/// How long a company is told of a sign-out.
const REVOKE: Duration = Duration::from_secs(5);

/// One sign-in, as it is stored (camelCase on disk and on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    /// The row it signs in to (`"openai"`, `"github-copilot"`, `"xai"`, `"gitlab"`, `"google"`,
    /// `"anthropic"`).
    pub company: String,
    pub access_token: String,
    /// `None` where the company issued none (GitHub's device-flow token).
    pub refresh_token: Option<String>,
    /// `None` where the token does not expire.
    pub expires_at_ms: Option<i64>,
    /// The client the tokens were issued to. A refresh names it again.
    pub client_id: String,
    /// The secret sent with it, where the company wants one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Who the person is there: an email, a GitHub login, a ChatGPT account id.
    pub account: Option<String>,
    /// The host the sign-in went to: a GitHub Enterprise domain, a GitLab instance.
    pub site: String,
    /// Where a code or a refresh token is exchanged.
    pub token_url: String,
    /// The API a request of this account goes to.
    pub api_base: String,
    pub scope: Option<String>,
    /// The redirect a refresh of a GitLab login must repeat.
    pub redirect_uri: Option<String>,
    /// This machine's id at OpenAI (`urn:uuid:...`), saved before the first sign-in.
    pub host_id: Option<String>,
    /// Google's ES256 key, kept with the login it signs for.
    pub key: Option<Key>,
    /// The last `DPoP-Nonce` Google sent.
    pub nonce: Option<String>,
    /// When the sign-in itself ends, and the person has to sign in again, where the company says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at_ms: Option<i64>,
    /// What Claude Code has to know of a Claude account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude: Option<Claude>,
}

impl Login {
    /// The header naming the account a request is for, where one is needed: OpenAI reads
    /// `ChatGPT-Account-ID` on every request made with a subscription token.
    #[must_use]
    pub fn account_header(&self) -> Option<(&'static str, &str)> {
        let wants = row(&self.company).is_some_and(|row| row.wants == Wants::AgentHost);
        wants.then(|| {
            (
                "chatgpt-account-id",
                self.account.as_deref().unwrap_or_default(),
            )
        })
    }

    /// Where a request of this account goes.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.api_base.as_str()
    }

    /// How long the access token lasts from `now_ms`; `None` where it does not expire.
    #[must_use]
    pub fn expires_in_ms(&self, now_ms: i64) -> Option<i64> {
        self.expires_at_ms.map(|at| at - now_ms)
    }

    /// Whether the daemon's renewal should refresh it now. A login with no refresh token
    /// never is (nothing to refresh with); one with no expiry is due at once.
    #[must_use]
    pub fn needs_refresh(&self, now_ms: i64) -> bool {
        self.refresh_token.is_some() && self.expires_at_ms.is_none_or(|at| now_ms + SOON_MS >= at)
    }

    /// A copy for the console or a log: no token, no key.
    #[must_use]
    pub fn describe(&self) -> String {
        let who = self.account.as_deref().unwrap_or("an account");
        format!("{} as {who} at {}", self.company, self.site)
    }
}

/// Why a refresh did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// The refresh token is dead: sign in again.
    #[error("{0}")]
    Again(String),
    /// The company did not answer, or not properly: nothing a sign-in fixes.
    #[error("{0}")]
    Later(String),
}

impl From<Refused> for Fault {
    fn from(why: Refused) -> Self {
        match why {
            Refused::Again(why) => Self::Again(why),
            Refused::Later(why) => Self::Later(why),
        }
    }
}

impl From<Fault> for Refused {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Again(why) => Self::Again(why),
            other => Self::Later(other.to_string()),
        }
    }
}

/// What a token endpoint hands back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tokens {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_in: Option<u64>,
    /// How long the sign-in itself lasts, in seconds, where the company says.
    pub lasts: Option<u64>,
    pub scope: Option<String>,
}

impl Tokens {
    /// The tokens in a set of parameters, as either kind of endpoint spells them.
    fn parse(pairs: &[(String, String)]) -> Self {
        let get = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Self {
            access_token: get("access_token"),
            refresh_token: get("refresh_token"),
            id_token: get("id_token"),
            expires_in: get("expires_in").and_then(|value| value.parse().ok()),
            lasts: get("refresh_token_expires_in").and_then(|value| value.parse().ok()),
            scope: get("scope"),
        }
    }

    /// The tokens of a successful answer that carries an access token.
    #[must_use]
    pub fn from_reply(reply: &Reply) -> Option<Self> {
        if !reply.ok() {
            return None;
        }
        let tokens = Self::parse(&pairs(reply));
        tokens.access_token.as_ref()?;
        Some(tokens)
    }
}

/// The parameters of an answer: a JSON object's string and number members, else a form.
pub(super) fn pairs(reply: &Reply) -> Vec<(String, String)> {
    if let Some(Value::Object(map)) = reply.json() {
        return map
            .into_iter()
            .filter_map(|(key, value)| match value {
                Value::String(text) => Some((key, text)),
                Value::Number(number) => Some((key, number.to_string())),
                _ => None,
            })
            .collect();
    }
    url::form_urlencoded::parse(reply.body.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// A non-negative whole number of seconds in a JSON value.
pub(super) fn seconds(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.to_string().split('.').next()?.parse().ok()),
        Value::String(text) => text.trim().split('.').next()?.parse().ok(),
        _ => None,
    }
}

/// One refresh, one request: the daemon's renewal calls this. `Again` means the lineage is
/// dead and the person signs in again; `Later` means the company did not answer and the
/// next run tries again. A rotated refresh token replaces the old one in the answer.
pub fn refresh(login: &Login) -> Result<Login, Refused> {
    let Some(row) = row(&login.company) else {
        return Err(Refused::Again(format!(
            "\"{}\" is not a sign-in cdeck knows. Sign in again.",
            login.company
        )));
    };
    match row.refresh {
        Refresh::None => Ok(login.clone()),
        _ => refresh_with(row, login),
    }
}

/// Tell the company that a login is over, where it takes that. The login goes from this machine
/// whatever it answers.
pub fn revoke(login: &Login) {
    let Some(token) = login.refresh_token.as_deref() else {
        return;
    };
    let at = row(&login.company)
        .and_then(|row| row.revoke)
        .and_then(|path| url::Url::parse(&login.token_url).ok()?.join(path).ok());
    if let Some(at) = at {
        let body = Body::form(&[("token", token)]);
        if let Err(why) = http::send(&Request::post_form(at.as_str(), body), REVOKE) {
            tracing::info!(login = %login.describe(), %why, "the company was not told of a sign-out");
        }
    }
}

/// The request for tokens, in the form that the company takes.
pub(super) fn for_tokens<'a>(row: &Row, url: &'a str, body: Body) -> Request<'a> {
    let fields = || {
        let fields = body.0.iter();
        fields.map(|(name, value)| (name.clone(), Value::from(value.as_str())))
    };
    let fields = (row.refresh == Refresh::Json).then(|| Value::Object(fields().collect()));
    fields.map_or_else(
        || Request::post_form(url, body),
        |fields| Request::post_json(url, &fields),
    )
}

/// What a refresh repeats of the sign-in, where the company wants that.
fn repeated(row: &Row, login: &Login) -> Result<Option<(&'static str, String)>, Refused> {
    match row.refresh {
        Refresh::Resource => Ok(Some(("resource", login.api_base.clone()))),
        Refresh::Redirect => {
            let redirect = login.redirect_uri.clone().ok_or_else(|| {
                Refused::Again(format!(
                    "This {} login has no registered redirect. Sign in again.",
                    row.label
                ))
            });
            redirect.map(|redirect| Some(("redirect_uri", redirect)))
        }
        _ => Ok(None),
    }
}

/// What a refresh of `login` says.
fn asked_for(row: &Row, login: &Login) -> Result<Body, Refused> {
    let token = login.refresh_token.as_deref().filter(|t| !t.is_empty());
    let token = token.ok_or_else(|| {
        Refused::Again(format!(
            "This {} login has no refresh token. Sign in again.",
            row.label
        ))
    })?;
    let mut body = Body::form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", token),
        ("client_id", login.client_id.as_str()),
    ]);
    let secret = login.client_secret.clone();
    let more = secret.map(|secret| ("client_secret", secret));
    let more = more.into_iter().chain(repeated(row, login)?);
    body.0
        .extend(more.map(|(name, value)| (name.to_owned(), value)));
    Ok(body)
}

/// The company's answer to `body`, and the nonce for the next proof where one is sent.
fn answer(row: &Row, login: &Login, body: Body) -> Result<(Reply, Option<String>), Fault> {
    if let Some(key) = &login.key {
        dpop::refresh(&login.token_url, &body, key, login.nonce.as_deref())
    } else {
        let request = for_tokens(row, &login.token_url, body);
        http::send(&request, CALL).map(|reply| (reply, None))
    }
}

fn refresh_with(row: &Row, login: &Login) -> Result<Login, Refused> {
    let (reply, nonce) = answer(row, login, asked_for(row, login)?)?;
    let refused = (!reply.ok()).then(|| refused_by(row, &reply));
    refused.map_or(Ok(()), Err)?;
    let tokens = Tokens::from_reply(&reply).ok_or_else(|| {
        Refused::Later(format!(
            "{} answered the refresh without an access token.",
            row.label
        ))
    })?;
    Ok(Login {
        nonce,
        ..renewed(login, tokens)
    })
}

fn refused_by(row: &Row, reply: &Reply) -> Refused {
    let refusal = Refusal::of(reply);
    let said = refusal.text(reply.status);
    if refusal.is_final(reply.status) {
        return Refused::Again(format!(
            "{} refused the refresh token ({said}). Sign in again.",
            row.label
        ));
    }
    Refused::Later(format!(
        "{} did not refresh the token ({said}). It is tried again later.",
        row.label
    ))
}

/// The moment `secs` from now.
pub(super) fn ends_in(secs: u64) -> i64 {
    let lives = i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX);
    crate::model::time::now_ms().saturating_add(lives)
}

fn renewed(login: &Login, tokens: Tokens) -> Login {
    Login {
        access_token: tokens.access_token.unwrap_or_default(),
        refresh_token: tokens.refresh_token.or_else(|| login.refresh_token.clone()),
        expires_at_ms: Some(ends_in(tokens.expires_in.unwrap_or(DEFAULT_TOKEN_SECS))),
        ends_at_ms: tokens.lasts.map(ends_in).or(login.ends_at_ms),
        scope: tokens.scope.or_else(|| login.scope.clone()),
        ..login.clone()
    }
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
