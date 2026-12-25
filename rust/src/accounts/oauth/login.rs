//! A [`Login`] is what one sign-in leaves: the tokens, the client they were issued to,
//! the account and the API they belong to, and when they stop working. One refresher keeps
//! it alive, the daemon's renewal: [`refresh`] makes the one request, and
//! [`RefreshLocks`] holds every caller of one login to that request. Nothing here starts a
//! thread, and nothing reads another program's credential file.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::browser::{Callback, Flow};
use super::device::{self, Code};
use super::dpop::{self, Key};
use super::http::{self, Body, CALL, Reply, Request};
use super::pkce;
use super::{App, Fault, Options, Refresh, Row, RowKind, Urls, Wants, row};

/// How long an access token lives when the company does not say.
const DEFAULT_TOKEN_SECS: u64 = 3600;
/// A token this close to its expiry is refreshed.
pub const SOON_MS: i64 = 5 * 60_000;
/// OpenAI's token-sharing scope: a sign-in that ends without it is not a ChatGPT login.
const TOKEN_SHARING: &str = "chatgpt.tokens.use.direct";
/// Where OpenAI's id token carries the account.
const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";
/// Google's scope for the plan: a sign-in that ends without it cannot use it.
const PER_USER_QUOTA: &str = "https://www.googleapis.com/auth/generative-language.peruserquota";
/// How far this machine's clock may be ahead of the one that wrote an id token, in seconds.
const LEEWAY_SECS: i64 = 60;
/// How long a company is told of a sign-out.
const REVOKE: Duration = Duration::from_secs(5);
/// Finished refreshes remembered, so a caller arriving late gets its result.
const REMEMBERED: usize = 64;

/// One sign-in, as it is stored (camelCase on disk and on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    /// The row it signs in to (`"openai"`, `"github-copilot"`, `"xai"`, `"gitlab"`, `"google"`).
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
}

impl Login {
    /// `Authorization: Bearer <token>`.
    #[must_use]
    pub fn bearer(&self) -> (String, String) {
        (
            "authorization".to_owned(),
            format!("Bearer {}", self.access_token),
        )
    }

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

    /// The lineage this login belongs to: a fingerprint of its refresh token (its access
    /// token where it has none). Two callers holding the same lineage share one refresh.
    #[must_use]
    pub fn lineage(&self) -> String {
        self.refresh_token
            .as_deref()
            .or(Some(self.access_token.as_str()))
            .and_then(crate::model::renew_state::fingerprint)
            .unwrap_or_default()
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

/// What a token endpoint hands back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tokens {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_in: Option<u64>,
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

/// What the person is shown during a sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<'a> {
    /// Open this address in a browser.
    Url(&'a str),
    /// Type `user_code` at `uri`, or open `complete` where the company gives one.
    Code {
        uri: &'a str,
        user_code: &'a str,
        complete: Option<&'a str>,
    },
}

/// Run a row's sign-in to a [`Login`]. `show` is given the address or the code to put in
/// front of the person; `cancel` ends it when it answers true.
pub fn sign_in(
    row: &Row,
    urls: &Urls,
    app: &App<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    match row.kind {
        RowKind::Device => in_device(row, urls, app, options, cancel, show),
        RowKind::Browser => in_browser(row, urls, app, options, cancel, show),
    }
}

/// What the authorization page was given, which the exchange and the last step repeat.
#[derive(Default)]
struct Asked {
    nonce: String,
    redirect: String,
    verifier: String,
    /// This machine's id at OpenAI, given or freshly drawn.
    host_id: Option<String>,
    /// The key that signs for the login, where the company wants a proof.
    key: Option<Key>,
}

fn in_device(
    row: &Row,
    urls: &Urls,
    app: &App<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    let code: Code = device::request(row, urls, app.id, options)?;
    show(Step::Code {
        uri: &code.verification_uri,
        user_code: &code.user_code,
        complete: code.verification_uri_complete.as_deref(),
    });
    let issued = Issued {
        client_id: app.id.to_owned(),
        tokens: device::poll(row, urls, app.id, &code, options, cancel)?,
    };
    finish(row, urls, app, &Asked::default(), issued)
}

/// The page the browser ends on says what became of the whole sign-in, so the last step runs
/// before it is answered.
fn in_browser(
    row: &Row,
    urls: &Urls,
    app: &App<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    let Some(endpoint) = urls.authorize.as_deref().filter(|u| !u.is_empty()) else {
        return Err(Fault::Needs(format!(
            "{} has no browser sign-in.",
            row.label
        )));
    };
    let flow = Flow::start(row.port, row.callback_path, row.label)?;
    let nonce = pkce::random(32)?;
    let agent_host = match row.wants {
        Wants::AgentHost => Some(match app.host.filter(|id| !id.is_empty()) {
            Some(saved) => saved.to_owned(),
            None => format!("urn:uuid:{}", pkce::uuid()?),
        }),
        _ => None,
    };
    let app_name = row.client.app_name().unwrap_or_default();
    let mut extra: Vec<(&str, &str)> = row.extra.to_vec();
    match row.wants {
        Wants::Plain => {}
        Wants::Nonce => {
            extra.push(("nonce", nonce.as_str()));
            if asks_consent(app.id) {
                extra.push(("prompt", "consent"));
            }
        }
        Wants::AgentHost => {
            extra.push(("nonce", nonce.as_str()));
            extra.push((
                "ext_agent_host_id",
                agent_host.as_deref().unwrap_or_default(),
            ));
            // A client issued before signs in again under its own id and is not named again.
            if !app_name.is_empty() && row.client.registration() == Some(app.id) {
                extra.push(("agent_name_hint", app_name));
            }
        }
    }
    let url = flow.url(endpoint, app.id, row.scope, &extra)?;
    let asked = Asked {
        redirect: flow.redirect.clone(),
        verifier: flow.pkce.verifier.clone(),
        nonce,
        host_id: agent_host,
        key: (row.refresh == Refresh::Dpop).then(Key::new).transpose()?,
    };
    show(Step::Url(&url));
    flow.wait(options, cancel, |callback| {
        let issued = exchange(row, urls, app, &asked, callback)?;
        finish(row, urls, app, &asked, issued)
    })
}

/// What the token endpoint gave, and under which client.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Issued {
    tokens: Tokens,
    client_id: String,
}

/// A code for tokens: the PKCE verifier proves this is the app that asked. OpenAI answers
/// with the client it issued on the callback, and that is the one the code is for.
fn exchange(
    row: &Row,
    urls: &Urls,
    app: &App<'_>,
    asked: &Asked,
    callback: &Callback,
) -> Result<Issued, Fault> {
    let client_id = callback
        .get("client_id")
        .filter(|_| row.client.app_name().is_some())
        .unwrap_or(app.id);
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", callback.code.as_str()),
        ("redirect_uri", asked.redirect.as_str()),
        ("client_id", client_id),
        ("code_verifier", asked.verifier.as_str()),
    ];
    if let Some(secret) = app.secret {
        fields.push(("client_secret", secret));
    }
    if row.refresh == Refresh::Resource {
        fields.push(("resource", row.api_base));
    }
    let body = Body::form(&fields);
    let reply = match &asked.key {
        Some(key) => dpop::exchange(&urls.token, &body, key, &callback.code)?,
        None => http::send(&Request::post_form(&urls.token, body), CALL)?,
    };
    if !reply.ok() {
        let failure = failure_of(&reply);
        let message = if failure.error.eq_ignore_ascii_case("invalid_grant") {
            format!(
                "The authorization code was refused (invalid_grant). Codes are single-use and expire quickly; start the {} sign-in again.",
                row.label
            )
        } else {
            format!(
                "{} refused the sign-in: {}",
                row.label,
                failure.text(reply.status)
            )
        };
        return Err(if reply.status >= 500 {
            Fault::Later(message)
        } else {
            Fault::Again(message)
        });
    }
    let tokens = Tokens::from_reply(&reply).ok_or_else(|| {
        Fault::Later(format!(
            "{} answered the sign-in without an access token.",
            row.label
        ))
    })?;
    Ok(Issued {
        client_id: client_id.to_owned(),
        tokens,
    })
}

/// The company-specific step that follows the exchange, and the [`Login`].
fn finish(
    row: &Row,
    urls: &Urls,
    app: &App<'_>,
    asked: &Asked,
    issued: Issued,
) -> Result<Login, Fault> {
    let Issued { tokens, client_id } = issued;
    let Tokens {
        access_token,
        refresh_token,
        id_token,
        expires_in,
        scope,
    } = tokens;
    let access_token = access_token.unwrap_or_default();
    let (account, api_base) = match row.refresh {
        Refresh::None => copilot_account(row, urls, &access_token)?,
        Refresh::Resource => {
            let claims = openai_claims(row, scope.as_deref(), id_token.as_deref(), &asked.nonce)?;
            (Some(claims), urls.api_base.clone())
        }
        Refresh::Dpop => {
            consent_wanted(&client_id, refresh_token.is_none());
            if refresh_token.is_none() {
                return Err(Fault::Again(format!(
                    "{} gave no lasting sign-in. Sign in again: it then asks you to allow it anew.",
                    row.label
                )));
            }
            let id = id_token.as_deref();
            let email = google_claims(row, scope.as_deref(), id, &asked.nonce, &client_id)?;
            (Some(email), urls.api_base.clone())
        }
        _ => (None, urls.api_base.clone()),
    };
    let expires_at_ms = (row.refresh != Refresh::None).then(|| {
        crate::model::time::now_ms().saturating_add(
            i64::try_from(expires_in.unwrap_or(DEFAULT_TOKEN_SECS) * 1000).unwrap_or(i64::MAX),
        )
    });
    let login = Login {
        company: row.name.to_owned(),
        access_token,
        refresh_token,
        expires_at_ms,
        client_id,
        client_secret: app.secret.map(str::to_owned),
        account,
        site: site_of(row, urls),
        token_url: urls.token.clone(),
        api_base,
        scope,
        redirect_uri: (row.refresh == Refresh::Redirect).then(|| asked.redirect.clone()),
        host_id: asked.host_id.clone(),
        key: asked.key.clone(),
        nonce: None,
    };
    if login.key.is_none() {
        return Ok(login);
    }
    // Refreshed at once, so that a key the company does not take is found now and not in an hour.
    refresh(&login).map_err(|why| match why {
        Refused::Again(why) => Fault::Again(why),
        Refused::Later(why) => Fault::Later(why),
    })
}

/// The clients whose last sign-in brought no refresh token: Google sends one only when the person
/// has just allowed the app, so the next one asks them to.
static WANT_CONSENT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn asks_consent(client_id: &str) -> bool {
    WANT_CONSENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(client_id)
}

fn consent_wanted(client_id: &str, wanted: bool) {
    let mut held = WANT_CONSENT.lock().unwrap_or_else(PoisonError::into_inner);
    if wanted {
        held.insert(client_id.to_owned());
    } else {
        held.remove(client_id);
    }
}

/// Where the sign-in went, from its token endpoint (`https://gitlab.example.com`).
fn site_of(row: &Row, urls: &Urls) -> String {
    let usual = row.urls(None).token;
    let path = usual.strip_prefix(row.issuer).unwrap_or(&usual);
    urls.token
        .strip_suffix(path)
        .map_or_else(|| row.issuer.to_owned(), str::to_owned)
}

/// GitHub's `copilot_internal/user`: whether Copilot is on for this account, and which API
/// serves it. A failed lookup keeps the default API (the company's hiccup is not a denial);
/// an explicit "no Copilot" ends the sign-in.
fn copilot_account(row: &Row, urls: &Urls, token: &str) -> Result<(Option<String>, String), Fault> {
    let Some(user) = urls.user.as_deref() else {
        return Err(Fault::Needs(format!("{} has no user endpoint.", row.label)));
    };
    let bearer = format!("Bearer {token}");
    let request = Request::get(
        user,
        &[
            ("authorization", bearer.as_str()),
            ("x-github-api-version", USER_API_VERSION),
        ],
    );
    let Ok(reply) = http::send(&request, CALL) else {
        return Ok((None, urls.api_base.clone()));
    };
    let Some(value) = reply.json().filter(|_| reply.ok()) else {
        return Ok((None, urls.api_base.clone()));
    };
    let flag = |name: &str| value.get(name).and_then(Value::as_bool);
    if flag("chat_enabled") == Some(false) {
        return Err(Fault::Again(
            if flag("can_signup_for_limited") == Some(true) {
                "This GitHub account is not signed up for GitHub Copilot. Sign up for Copilot Free at https://github.com/features/copilot/plans and sign in again.".to_owned()
            } else {
                "This GitHub account does not have GitHub Copilot access. It needs an active Copilot subscription or a seat assigned by an organization.".to_owned()
            },
        ));
    }
    let api_base = value
        .pointer("/endpoints/api")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|api| !api.is_empty())
        .map_or_else(
            || urls.api_base.clone(),
            |api| api.trim_end_matches('/').to_owned(),
        );
    let account = value
        .get("login")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok((account, api_base))
}

/// The API version GitHub's Copilot API is asked with on a user lookup (OpenCode, 24 Dec 2026).
pub const USER_API_VERSION: &str = "2025-04-01";
/// The API version GitHub's Copilot model API is asked with (OpenCode, 24 Dec 2026).
pub const COPILOT_API_VERSION: &str = "2026-08-01";

/// OpenAI's id token says which ChatGPT account this is. It is read without a signature
/// check (no JOSE verifier is in this crate): it came from OpenAI's endpoint over TLS, with
/// this sign-in's nonce in it, and a request also carries its access token.
fn openai_claims(
    row: &Row,
    scope: Option<&str>,
    id_token: Option<&str>,
    nonce: &str,
) -> Result<String, Fault> {
    let granted = scope.unwrap_or_default();
    if !granted.split(' ').any(|s| s == TOKEN_SHARING) {
        return Err(Fault::Again(format!(
            "The {} sign-in finished without token sharing. Sign in again and allow it, or use an API key.",
            row.label
        )));
    }
    let claims = id_claims(row, id_token, nonce)?;
    let auth = claims.get(OPENAI_AUTH_CLAIM);
    let account = auth
        .and_then(|auth| auth.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            Fault::Again(format!(
                "The {} ID token names no account. Sign in again.",
                row.label
            ))
        })?;
    Ok(account.to_owned())
}

/// What an id token says, when it is this sign-in's.
fn id_claims(row: &Row, id_token: Option<&str>, nonce: &str) -> Result<Value, Fault> {
    let Some(id_token) = id_token else {
        return Err(Fault::Again(format!(
            "{} did not return an ID token. Sign in again.",
            row.label
        )));
    };
    let claims = pkce::jwt_payload(id_token).ok_or_else(|| {
        Fault::Later(format!(
            "{} returned an ID token that cannot be read.",
            row.label
        ))
    })?;
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(Fault::Again(format!(
            "The {} ID token belongs to another sign-in attempt. Sign in again.",
            row.label
        )));
    }
    Ok(claims)
}

/// Google's id token says whose account this is. It is read as OpenAI's is; besides, it has to be
/// Google's, for this app, and in date.
fn google_claims(
    row: &Row,
    scope: Option<&str>,
    id_token: Option<&str>,
    nonce: &str,
    client_id: &str,
) -> Result<String, Fault> {
    let granted = scope.unwrap_or_default();
    if !granted.split(' ').any(|s| s == PER_USER_QUOTA) {
        return Err(Fault::Again(format!(
            "The {} sign-in finished without the use of your plan. Sign in again and leave that box ticked.",
            row.label
        )));
    }
    let claims = id_claims(row, id_token, nonce)?;
    let text = |name: &str| claims.get(name).and_then(Value::as_str).unwrap_or_default();
    let issuer = text("iss");
    let google = issuer == row.issuer || row.issuer.strip_prefix("https://") == Some(issuer);
    let now = crate::model::time::now_ms() / 1000;
    let until = claims.get("exp").and_then(Value::as_i64).unwrap_or(0);
    if !google || text("aud") != client_id || until + LEEWAY_SECS < now {
        return Err(Fault::Again(format!(
            "The {} ID token is not for this app, or out of date. Sign in again.",
            row.label
        )));
    }
    Some(text("email"))
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            Fault::Again(format!(
                "The {} ID token names no account. Sign in again.",
                row.label
            ))
        })
}

/// An error answer.
struct Failure {
    error: String,
    description: Option<String>,
}

impl Failure {
    fn text(&self, status: u16) -> String {
        match (self.error.as_str(), self.description.as_deref()) {
            ("", None) => format!("HTTP {status}"),
            ("", Some(description)) => description.to_owned(),
            (error, None) => error.to_owned(),
            (error, Some(description)) => format!("{error}: {description}"),
        }
    }
}

fn failure_of(reply: &Reply) -> Failure {
    let pairs = pairs(reply);
    let get = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    Failure {
        error: get("error").unwrap_or_default(),
        description: get("error_description"),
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

fn refresh_with(row: &Row, login: &Login) -> Result<Login, Refused> {
    let Some(token) = login.refresh_token.as_deref().filter(|t| !t.is_empty()) else {
        return Err(Refused::Again(format!(
            "This {} login has no refresh token. Sign in again.",
            row.label
        )));
    };
    let mut body = Body::form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", token),
        ("client_id", login.client_id.as_str()),
    ]);
    if let Some(secret) = &login.client_secret {
        body.0.push(("client_secret".to_owned(), secret.clone()));
    }
    match row.refresh {
        Refresh::Resource => body.0.push(("resource".to_owned(), login.api_base.clone())),
        Refresh::Redirect => {
            let Some(redirect) = login.redirect_uri.as_deref() else {
                return Err(Refused::Again(format!(
                    "This {} login has no registered redirect. Sign in again.",
                    row.label
                )));
            };
            body.0
                .push(("redirect_uri".to_owned(), redirect.to_owned()));
        }
        _ => {}
    }
    let asked = match &login.key {
        Some(key) => dpop::refresh(&login.token_url, &body, key, login.nonce.as_deref()),
        None => {
            http::send(&Request::post_form(&login.token_url, body), CALL).map(|reply| (reply, None))
        }
    };
    let (reply, nonce) = asked.map_err(|fault| match fault {
        Fault::Again(why) => Refused::Again(why),
        other => Refused::Later(other.to_string()),
    })?;
    if !reply.ok() {
        return Err(refused_by(row, &reply));
    }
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

/// The tokens that died with the refresh, as the companies spell them.
const DEAD: [&str; 8] = [
    "invalid_grant",
    "invalid_client",
    "unauthorized_client",
    "expired_token",
    "refresh_token_expired",
    "refresh_token_reused",
    "refresh_token_invalidated",
    "refresh token expired",
];

fn refused_by(row: &Row, reply: &Reply) -> Refused {
    let failure = failure_of(reply);
    let code = failure.error.to_ascii_lowercase();
    let said = failure.text(reply.status);
    if DEAD.contains(&code.as_str()) || (reply.status == 401 && code.is_empty()) {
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

fn renewed(login: &Login, tokens: Tokens) -> Login {
    Login {
        access_token: tokens.access_token.unwrap_or_default(),
        refresh_token: tokens.refresh_token.or_else(|| login.refresh_token.clone()),
        expires_at_ms: Some(
            crate::model::time::now_ms().saturating_add(
                i64::try_from(tokens.expires_in.unwrap_or(DEFAULT_TOKEN_SECS) * 1000)
                    .unwrap_or(i64::MAX),
            ),
        ),
        scope: tokens.scope.or_else(|| login.scope.clone()),
        ..login.clone()
    }
}

/// One refresh in flight per login, whoever asks. The daemon's renewal owns one; a usage
/// poller that finds a token about to expire calls the same one and waits.
#[derive(Debug, Default)]
pub struct RefreshLocks {
    state: Mutex<RefreshState>,
}

#[derive(Debug, Default)]
struct RefreshState {
    held: HashMap<String, Arc<Mutex<()>>>,
    /// `(lineage, result)`: what the last refresh of each lineage came to, oldest first.
    done: VecDeque<(String, Result<Login, Refused>)>,
}

impl RefreshLocks {
    /// Refresh `login` through `work`, once: a caller that arrives while another is
    /// refreshing the same lineage waits, then gets that caller's answer.
    pub fn refresh(
        &self,
        login: &Login,
        work: impl FnOnce(&Login) -> Result<Login, Refused>,
    ) -> Result<Login, Refused> {
        let lineage = login.lineage();
        let lock = {
            let mut state = self.lock();
            Arc::clone(state.held.entry(lineage.clone()).or_default())
        };
        let _turn = lock.lock().unwrap_or_else(PoisonError::into_inner);
        // What the lineage last came to answers this caller, unless it is the very token the
        // caller holds and finds old (a company that keeps the refresh token keeps the lineage).
        if let Some((_, done)) = self.lock().done.iter().find(|(at, _)| at == &lineage)
            && done
                .as_ref()
                .map_or(true, |last| last.access_token != login.access_token)
        {
            return done.clone();
        }
        let result = work(login);
        // A company that did not answer said nothing about the lineage: the next caller asks again.
        if matches!(result, Err(Refused::Later(_))) {
            return result;
        }
        let mut state = self.lock();
        state.done.retain(|(at, _)| at != &lineage);
        while state.done.len() >= REMEMBERED {
            state.done.pop_front();
        }
        state.done.push_back((lineage, result.clone()));
        result
    }
}

impl RefreshLocks {
    fn lock(&self) -> std::sync::MutexGuard<'_, RefreshState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use base64::Engine as _;

    use super::super::Port;
    use super::*;
    use crate::model::testkit::{Answer, Requests, http_server};

    fn gitlab_login(token_url: &str) -> Login {
        Login {
            company: "gitlab".to_owned(),
            access_token: "glpat_old".to_owned(),
            refresh_token: Some("glrt_old".to_owned()),
            expires_at_ms: Some(crate::model::time::now_ms() + 60_000),
            client_id: "app-1".to_owned(),
            client_secret: None,
            account: Some("me@example.test".to_owned()),
            site: "https://gitlab.example.com".to_owned(),
            token_url: token_url.to_owned(),
            api_base: "https://gitlab.example.com/api/v4".to_owned(),
            scope: Some("api".to_owned()),
            redirect_uri: Some("http://127.0.0.1:8080/callback".to_owned()),
            host_id: None,
            key: None,
            nonce: None,
        }
    }

    fn redirect_of(login: &Login) -> &str {
        login.redirect_uri.as_deref().unwrap_or_default()
    }

    fn saw(seen: &Requests, path: &str) -> Vec<crate::model::testkit::Seen> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|ask| ask.path() == path)
            .cloned()
            .collect()
    }

    #[test]
    fn a_gitlab_refresh_rotates_the_token_and_repeats_the_registered_redirect() {
        let (base, seen) = http_server(|_| {
            Answer::ok(&serde_json::json!({
                "access_token": "glb_new", "token_type": "bearer", "refresh_token": "glrt_new",
                "scope": "api", "created_at": 1_700_000_000_u64
            }))
        });
        let login = gitlab_login(&format!("{base}/oauth/token"));
        let before = crate::model::time::now_ms();
        let new = refresh(&login).unwrap();
        let asked = seen.lock().unwrap();
        assert_eq!(
            asked[0].form("grant_type").as_deref(),
            Some("refresh_token")
        );
        assert_eq!(asked[0].form("refresh_token").as_deref(), Some("glrt_old"));
        assert_eq!(asked[0].form("client_id").as_deref(), Some("app-1"));
        assert_eq!(
            asked[0].form("redirect_uri").as_deref(),
            Some("http://127.0.0.1:8080/callback")
        );
        assert!(
            asked[0].form("client_secret").is_none(),
            "a public client sends no secret"
        );
        assert_eq!(
            asked[0].header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        drop(asked);
        assert_eq!(
            (new.access_token.as_str(), new.refresh_token.as_deref()),
            ("glb_new", Some("glrt_new"))
        );
        let left = new.expires_in_ms(crate::model::time::now_ms()).unwrap();
        assert!(
            (3_500_000..=3_600_000).contains(&left),
            "{left}: a life the reply leaves out is taken as an hour"
        );
        assert_eq!(new.client_id, "app-1", "the issuing client is kept");
        assert!(
            login.needs_refresh(before) && !new.needs_refresh(before),
            "the old one was due, the new one is not"
        );
    }

    #[test]
    fn a_dead_refresh_token_says_sign_in_again_and_a_silent_company_says_try_later() {
        for (status, answer, expected) in [
            (
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
                Refused::Again(
                    "GitLab refused the refresh token (invalid_grant: expired). Sign in again."
                        .into(),
                ),
            ),
            (
                400,
                r#"{"error":"invalid_client"}"#,
                Refused::Again(
                    "GitLab refused the refresh token (invalid_client). Sign in again.".into(),
                ),
            ),
            (
                400,
                r#"{"error":"server_error"}"#,
                Refused::Later(
                    "GitLab did not refresh the token (server_error). It is tried again later."
                        .into(),
                ),
            ),
            (
                200,
                "not json",
                Refused::Later("GitLab answered the refresh without an access token.".into()),
            ),
            (
                200,
                r#"{"access_token":""}"#,
                Refused::Later("GitLab answered the refresh without an access token.".into()),
            ),
            (
                401,
                r#"{"error_description":"token expired"}"#,
                Refused::Again(
                    "GitLab refused the refresh token (token expired). Sign in again.".into(),
                ),
            ),
            (
                429,
                "",
                Refused::Later(
                    "GitLab did not refresh the token (HTTP 429). It is tried again later.".into(),
                ),
            ),
        ] {
            let (base, _) = http_server(move |_| Answer::status(status, answer));
            assert_eq!(
                refresh(&gitlab_login(&format!("{base}/oauth/token"))),
                Err(expected),
                "{answer}"
            );
        }
        let (base, _) = http_server(|_| Answer::status(503, "busy"));
        assert_eq!(
            refresh(&gitlab_login(&format!("{base}/oauth/token"))),
            Err(Refused::Later(
                "GitLab did not refresh the token (HTTP 503). It is tried again later.".into()
            ))
        );
        let (base, _) = http_server(|_| Answer::status(401, ""));
        assert_eq!(
            refresh(&gitlab_login(&format!("{base}/oauth/token"))),
            Err(Refused::Again(
                "GitLab refused the refresh token (HTTP 401). Sign in again.".into()
            ))
        );
        let mut poor = gitlab_login("https://gitlab.example.com/oauth/token");
        poor.refresh_token = None;
        assert_eq!(
            refresh(&poor),
            Err(Refused::Again(
                "This GitLab login has no refresh token. Sign in again.".into()
            ))
        );
        poor.redirect_uri = None;
        poor.refresh_token = Some("glrt_old".to_owned());
        assert_eq!(
            refresh(&poor),
            Err(Refused::Again(
                "This GitLab login has no registered redirect. Sign in again.".into()
            ))
        );
        let mut unknown = gitlab_login("https://x.test/oauth/token");
        unknown.company = "someone".to_owned();
        assert_eq!(
            refresh(&unknown),
            Err(Refused::Again(
                "\"someone\" is not a sign-in cdeck knows. Sign in again.".into()
            ))
        );
    }

    #[test]
    fn chatgpt_and_xai_send_what_their_token_endpoints_need_and_copilot_never_refreshes() {
        let (base, seen) = http_server(|_| {
            Answer::ok(&serde_json::json!({ "access_token": "new", "expires_in": 3600 }))
        });
        let chatgpt = Login {
            company: "openai".to_owned(),
            refresh_token: Some("rt-1".to_owned()),
            client_id: "issued-7".to_owned(),
            api_base: "https://api.openai.com/v1".to_owned(),
            token_url: format!("{base}/api/accounts/oauth/token"),
            redirect_uri: None,
            ..gitlab_login("")
        };
        assert_eq!(refresh(&chatgpt).unwrap().access_token, "new");
        let asked = seen.lock().unwrap();
        assert_eq!(asked[0].form("client_id").as_deref(), Some("issued-7"));
        assert_eq!(
            asked[0].form("resource").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(asked[0].form("refresh_token").as_deref(), Some("rt-1"));
        drop(asked);
        let xai = Login {
            company: "xai".to_owned(),
            refresh_token: Some("xrt-1".to_owned()),
            client_id: "b1a00492-073a-47ea-816f-4c329264a828".to_owned(),
            token_url: format!("{base}/oauth2/token"),
            ..gitlab_login("")
        };
        let new = refresh(&xai).unwrap();
        assert_eq!(
            new.refresh_token.as_deref(),
            Some("xrt-1"),
            "no new refresh token keeps the old one"
        );
        assert_eq!(
            saw(&seen, "/oauth2/token")[0].form("resource"),
            None,
            "xAI is sent no resource"
        );
        let copilot = Login {
            company: "github-copilot".to_owned(),
            refresh_token: None,
            expires_at_ms: None,
            ..gitlab_login(&format!("{base}/never"))
        };
        assert_eq!(refresh(&copilot), Ok(copilot.clone()));
        assert!(
            !copilot.needs_refresh(crate::model::time::now_ms()),
            "a token that does not expire is never refreshed"
        );
        assert!(saw(&seen, "/never").is_empty());
    }

    /// Google's id token for a sign-in with this nonce, one claim changed.
    fn google_id_token(nonce: &str, changed: &str, to: serde_json::Value) -> String {
        let mut claims = serde_json::json!({
            "iss": "https://accounts.google.com", "aud": "app-1", "email": "me@example.test",
            "nonce": nonce, "exp": crate::model::time::now_ms() / 1000 + 3600,
        });
        if !changed.is_empty() {
            claims[changed] = to;
        }
        let part = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("h.{part}.s")
    }

    /// One Google sign-in against a stand-in that gives `refresh_token` and answers a refresh with
    /// `refreshed`; its login, the address the browser was sent to, and what Google was asked.
    fn google_sign_in(
        refresh_token: Option<&'static str>,
        refreshed: fn(&crate::model::testkit::Seen) -> Answer,
    ) -> (
        Result<Login, Fault>,
        String,
        Vec<crate::model::testkit::Seen>,
    ) {
        let nonce = Arc::new(Mutex::new(String::new()));
        let held = Arc::clone(&nonce);
        let (base, seen) = http_server(move |asked| {
            if asked.form("grant_type").as_deref() == Some("refresh_token") {
                return refreshed(asked);
            }
            Answer::ok(&serde_json::json!({
                "access_token": "ga-1", "refresh_token": refresh_token, "expires_in": 3600,
                "scope": format!("openid email profile {PER_USER_QUOTA}"),
                "id_token": google_id_token(&held.lock().unwrap(), "", serde_json::Value::Null),
            }))
        });
        let google = *row("google").unwrap();
        let shown = Mutex::new(String::new());
        let (waiting, _) = browser_redirect(
            google,
            &google.urls(None).at(&base),
            None,
            "code=c1",
            &|url| {
                let address = url::Url::parse(url).unwrap();
                let pair = address.query_pairs().find(|(key, _)| key == "nonce");
                *nonce.lock().unwrap() = pair.unwrap().1.into_owned();
                url.clone_into(&mut shown.lock().unwrap());
            },
        );
        let login = waiting.join().unwrap();
        let asked = std::mem::take(&mut *seen.lock().unwrap());
        (login, shown.into_inner().unwrap(), asked)
    }

    #[test]
    fn a_google_sign_in_proves_its_key_at_once_and_asks_anew_for_a_lasting_one() {
        // Google wants a nonce of its own in the first refresh, as its guide says.
        let good = |asked: &crate::model::testkit::Seen| {
            let proof = asked.header("dpop").unwrap_or_default().to_owned();
            let claims = pkce::jwt_payload(&proof).unwrap();
            if claims.get("nonce").is_none() {
                return Answer::status(400, r#"{"error":"use_dpop_nonce"}"#)
                    .with_header("dpop-nonce", "n-1");
            }
            Answer::ok(&serde_json::json!({"access_token": "ga-2", "expires_in": 3600}))
        };
        let (login, address, asked) = google_sign_in(Some("gr-1"), good);
        let login = login.unwrap();
        assert!(!address.contains("prompt=consent"), "{address}");
        assert_eq!(asked.len(), 3, "the code once, the refresh twice");
        assert!(
            asked
                .iter()
                .all(|a| a.form("client_secret").as_deref() == Some("s-1"))
        );
        assert!(asked.iter().all(|a| a.header("dpop").is_some()));
        assert_eq!(
            login.access_token, "ga-2",
            "the refreshed token is the one kept"
        );
        assert_eq!(login.refresh_token.as_deref(), Some("gr-1"));
        assert_eq!(login.account.as_deref(), Some("me@example.test"));
        assert_eq!(login.nonce.as_deref(), Some("n-1"), "for the next proof");
        assert!(login.key.is_some() && login.client_secret.is_some());

        let refused = |_: &crate::model::testkit::Seen| {
            Answer::status(400, r#"{"error":"invalid_grant","error_description":"no"}"#)
        };
        let (login, _, _) = google_sign_in(Some("gr-1"), refused);
        assert!(
            matches!(login, Err(Fault::Again(_))),
            "found now, not in an hour"
        );

        let (login, _, asked) = google_sign_in(None, good);
        assert!(matches!(login, Err(Fault::Again(why)) if why.contains("no lasting")));
        assert_eq!(asked.len(), 1);
        let (login, address, _) = google_sign_in(Some("gr-2"), good);
        assert!(address.contains("prompt=consent"), "{address}");
        assert!(login.is_ok());
        let (_, address, _) = google_sign_in(Some("gr-2"), good);
        assert!(!address.contains("prompt=consent"), "asked once: {address}");
    }

    #[test]
    fn a_google_id_token_of_another_app_or_time_or_without_the_plan_is_refused() {
        let google = row("google").unwrap();
        let of = |scope: &str, changed: &str, to: serde_json::Value| {
            let token = google_id_token("n", changed, to);
            google_claims(google, Some(scope), Some(&token), "n", "app-1")
        };
        let good = format!("openid {PER_USER_QUOTA}");
        let none = serde_json::Value::Null;
        assert_eq!(of(&good, "", none.clone()).unwrap(), "me@example.test");
        assert!(of(&good, "iss", "accounts.google.com".into()).is_ok());
        assert!(of("openid email", "", none.clone()).is_err());
        assert!(google_claims(google, Some(&good), None, "n", "app-1").is_err());
        for (changed, to) in [
            ("iss", "https://accounts.example.test".into()),
            ("aud", "app-2".into()),
            ("exp", 1000.into()),
            ("nonce", "m".into()),
            ("email", none),
        ] {
            assert!(of(&good, changed, to).is_err(), "{changed}");
        }
    }

    #[test]
    fn a_sign_out_is_told_to_a_company_that_has_a_way_to_hear_it() {
        let (base, seen) = http_server(|_| Answer::ok(&serde_json::json!({})));
        let gitlab = gitlab_login(&format!("{base}/token"));
        revoke(&gitlab);
        assert!(seen.lock().unwrap().is_empty(), "GitLab's row has none");
        let google = Login {
            company: "google".to_owned(),
            ..gitlab
        };
        revoke(&Login {
            refresh_token: None,
            ..google.clone()
        });
        revoke(&google);
        let asked = seen.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].path(), "/revoke");
        assert_eq!(asked[0].form("token"), google.refresh_token);
    }

    #[test]
    fn two_callers_that_want_one_refresh_at_once_get_one_request() {
        // A slow company: its first answer takes long enough for a second caller to arrive.
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, seen) = http_server(move |_| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(400));
            }
            Answer::ok(
                &serde_json::json!({ "access_token": "glb_new", "refresh_token": "glrt_new", "expires_in": 7200 }),
            )
        });
        let login = gitlab_login(&format!("{base}/oauth/token"));
        let locks = Arc::new(RefreshLocks::default());
        let (first, second) = std::thread::scope(|scope| {
            let one = scope.spawn(|| locks.refresh(&login, refresh));
            std::thread::sleep(Duration::from_millis(100));
            let two = scope.spawn(|| locks.refresh(&login, refresh));
            (one.join().unwrap(), two.join().unwrap())
        });
        assert_eq!(first, second);
        assert_eq!(first.unwrap().access_token, "glb_new");
        assert_eq!(saw(&seen, "/oauth/token").len(), 1, "one request for both");
        let again = locks
            .refresh(&login, |_| {
                panic!("a late caller is answered from the first refresh")
            })
            .unwrap();
        assert_eq!(again.access_token, "glb_new");
        assert_eq!(saw(&seen, "/oauth/token").len(), 1);
        let fresh = locks.refresh(&again, refresh).unwrap();
        assert_ne!(
            fresh.lineage(),
            login.lineage(),
            "the rotated token is a new lineage"
        );
        assert_eq!(
            saw(&seen, "/oauth/token").len(),
            2,
            "and is refreshed on its own"
        );
    }

    fn fast() -> Options {
        Options {
            timeout: Duration::from_secs(10),
            min_poll: Duration::from_millis(5),
            safety: Duration::ZERO,
            slow_down: Duration::from_millis(5),
        }
    }

    /// Run a browser sign-in elsewhere, take the address it shows, and send the browser's
    /// redirect: its own `redirect_uri` with `query` and that address's `state`.
    fn browser_redirect(
        row: Row,
        urls: &Urls,
        host_id: Option<&'static str>,
        query: &str,
        on_show: &dyn Fn(&str),
    ) -> (std::thread::JoinHandle<Result<Login, Fault>>, (u16, String)) {
        let (send, receive) = mpsc::channel();
        let urls = urls.clone();
        let shown = move |step: Step<'_>| {
            if let Step::Url(url) = step {
                let _ = send.send(url.to_owned());
            }
        };
        let waiting = std::thread::spawn(move || {
            let app = App {
                id: row.client.registration().unwrap_or("app-1"),
                secret: (row.name == "google").then_some("s-1"),
                host: host_id,
            };
            sign_in(&row, &urls, &app, &fast(), &|| false, &shown)
        });
        let url = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        let pair = |name: &str| {
            url::Url::parse(&url)
                .unwrap()
                .query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        on_show(&url);
        let response = reqwest::blocking::get(format!(
            "{}?{query}&state={}",
            pair("redirect_uri"),
            pair("state")
        ))
        .unwrap();
        (
            waiting,
            (response.status().as_u16(), response.text().unwrap()),
        )
    }

    /// GitLab's row on a free port: 8080 belongs to whatever else runs on a test machine.
    fn gitlab_free() -> Row {
        Row {
            port: Port::Free,
            ..*row("gitlab").unwrap()
        }
    }

    #[test]
    fn a_gitlab_sign_in_exchanges_its_code_with_the_verifier_and_stores_what_a_request_needs() {
        let (base, seen) = http_server(|_| {
            Answer::ok(&serde_json::json!({
                "access_token": "glb-1", "refresh_token": "glrt-1", "token_type": "bearer", "scope": "api", "expires_in": 7200
            }))
        });
        let urls = row("gitlab").unwrap().urls(None).at(&base);
        let (waiting, page) = browser_redirect(gitlab_free(), &urls, None, "code=abc%201", &|_| {});
        assert_eq!(page.0, 200);
        assert!(page.1.contains("Signed in to GitLab."), "{}", page.1);
        let login = waiting.join().unwrap().unwrap();
        let asked = seen.lock().unwrap();
        assert_eq!(asked[0].path(), "/oauth/token");
        assert_eq!(
            asked[0].form("grant_type").as_deref(),
            Some("authorization_code")
        );
        assert_eq!(asked[0].form("code").as_deref(), Some("abc 1"));
        assert_eq!(
            asked[0].form("redirect_uri").as_deref(),
            Some(redirect_of(&login)),
            "the same redirect the authorization page was given"
        );
        assert_eq!(asked[0].form("client_id").as_deref(), Some("app-1"));
        let verifier = asked[0].form("code_verifier").unwrap();
        assert_eq!(verifier.len(), 43);
        assert!(asked[0].form("client_secret").is_none());
        drop(asked);
        assert_eq!(login.company, "gitlab");
        assert_eq!(
            (login.access_token.as_str(), login.refresh_token.as_deref()),
            ("glb-1", Some("glrt-1"))
        );
        assert_eq!(
            (login.site.as_str(), login.base_url()),
            (base.as_str(), format!("{base}/api/v4").as_str())
        );
        assert_eq!(login.token_url, format!("{base}/oauth/token"));
        assert!(redirect_of(&login).starts_with("http://127.0.0.1:"));
        assert_eq!(login.account_header(), None);
        assert_eq!(login.bearer().1, "Bearer glb-1");
        assert!(!login.needs_refresh(crate::model::time::now_ms()));
        let stored = serde_json::to_value(&login).unwrap();
        assert_eq!(stored["company"], "gitlab");
        assert!(
            stored.get("refreshToken").is_some() && stored.get("refresh_token").is_none(),
            "camelCase on disk"
        );
        let back: Login = serde_json::from_value(stored).unwrap();
        assert_eq!(back, login);
        assert!(!login.describe().contains("glb-1") && !login.describe().contains("glrt-1"));
    }

    #[test]
    fn a_chatgpt_sign_in_takes_the_client_openai_issued_and_the_account_of_its_id_token() {
        // The stand-in repeats the nonce the authorization page was given, as OpenAI does.
        let nonce = Arc::new(Mutex::new(String::new()));
        let (base, seen) = {
            let nonce = Arc::clone(&nonce);
            http_server(move |_| {
                let claims = serde_json::json!({
                    "iss": "https://auth.openai.com", "email": "me@example.test",
                    "nonce": nonce.lock().unwrap().clone(),
                    "https://api.openai.com/auth": { "chatgpt_account_id": "acc-9" }
                });
                let part = |value: &serde_json::Value| {
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
                };
                Answer::ok(&serde_json::json!({
                    "access_token": "oat-1", "refresh_token": "ort-1", "expires_in": 3600,
                    "id_token": format!("{}.{}.sig", part(&serde_json::json!({"alg":"RS256"})), part(&claims)),
                    "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
                }))
            })
        };
        let urls = row("openai").unwrap().urls(None).at(&base);
        let shown = Arc::new(Mutex::new(String::new()));
        let (waiting, page) = browser_redirect(
            *row("openai").unwrap(),
            &urls,
            Some("urn:uuid:11111111-2222-4333-8444-555555555555"),
            "code=c1&client_id=issued-7",
            &|url| {
                let pairs = url::Url::parse(url).unwrap();
                let pair = |name: &str| {
                    pairs
                        .query_pairs()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.into_owned())
                };
                *nonce.lock().unwrap() = pair("nonce").unwrap_or_default();
                *shown.lock().unwrap() = url.to_owned();
            },
        );
        assert_eq!(page.0, 200, "{}", page.1);
        let login = waiting.join().unwrap().unwrap();
        let asked = seen.lock().unwrap();
        assert_eq!(
            asked[0].form("client_id").as_deref(),
            Some("issued-7"),
            "the code is redeemed with the issued client"
        );
        assert_eq!(
            asked[0].form("resource").as_deref(),
            Some("https://api.openai.com/v1")
        );
        drop(asked);
        assert_eq!(login.client_id, "issued-7");
        assert_eq!(login.account.as_deref(), Some("acc-9"));
        assert_eq!(
            login.account_header(),
            Some(("chatgpt-account-id", "acc-9"))
        );
        assert_eq!(
            login.host_id.as_deref(),
            Some("urn:uuid:11111111-2222-4333-8444-555555555555"),
            "saved with the login for the next sign-in"
        );
        assert_eq!(
            login
                .expires_in_ms(crate::model::time::now_ms())
                .map(|left| (left + 999) / 1000),
            Some(3600)
        );
        let page = url::Url::parse(&shown.lock().unwrap()).unwrap();
        let shown = |name: &str| {
            page.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        assert_eq!(
            shown("client_id").as_deref(),
            Some("dynamic_agent_client"),
            "the registration placeholder"
        );
        assert_eq!(shown("agent_name_hint").as_deref(), Some("cdeck"));
        assert_eq!(shown("code_challenge_method").as_deref(), Some("S256"));
        assert_eq!(
            shown("scope").as_deref(),
            Some("openid profile email offline_access resource.invoke chatgpt.tokens.use.direct")
        );
        assert!(shown("nonce").is_some_and(|n| n.len() == 43));
        assert_eq!(
            shown("resource").as_deref(),
            Some("https://api.openai.com/v1")
        );
    }

    #[test]
    fn a_chatgpt_sign_in_without_token_sharing_or_with_another_nonce_is_refused() {
        let part = |value: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value);
        for (scope, nonce, expected) in [
            (
                "openid email",
                "n-1",
                "The ChatGPT sign-in finished without token sharing. Sign in again and allow it, or use an API key.",
            ),
            (
                "openid chatgpt.tokens.use.direct",
                "n-2",
                "The ChatGPT ID token belongs to another sign-in attempt. Sign in again.",
            ),
        ] {
            let (base, _) = http_server(move |_| {
                let claims = format!(
                    r#"{{"nonce":"{nonce}","https://api.openai.com/auth":{{"chatgpt_account_id":"acc-9"}}}}"#
                );
                Answer::ok(
                    &serde_json::json!({ "access_token": "a", "refresh_token": "r", "id_token": format!("h.{}.s", part(&claims)), "scope": scope }),
                )
            });
            let urls = row("openai").unwrap().urls(None).at(&base);
            let (waiting, page) =
                browser_redirect(*row("openai").unwrap(), &urls, None, "code=c1", &|_| {});
            assert_eq!(page.0, 400);
            let fault = waiting.join().unwrap().unwrap_err();
            assert_eq!(fault, Fault::Again(expected.to_owned()));
        }
    }

    #[test]
    fn a_copilot_sign_in_asks_github_whether_copilot_is_on_and_which_api_serves_the_account() {
        let (base, seen) = http_server(|ask| match ask.path() {
            "/login/device/code" => Answer::status(
                200,
                r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
            ),
            "/login/oauth/access_token" => Answer::ok(
                &serde_json::json!({ "access_token": "gho_1", "token_type": "bearer", "scope": "read:user" }),
            ),
            _ => Answer::ok(
                &serde_json::json!({ "login": "octocat", "chat_enabled": true, "endpoints": { "api": "https://api.individual.githubcopilot.com/" } }),
            ),
        });
        let urls = row("github-copilot").unwrap().urls(None).at(&base);
        let shown = Arc::new(Mutex::new(Vec::new()));
        let shown_to = {
            let shown = Arc::clone(&shown);
            move |step: Step<'_>| shown.lock().unwrap().push(format!("{step:?}"))
        };
        let login = sign_in(
            row("github-copilot").unwrap(),
            &urls,
            &app("Iv1.ours"),
            &fast(),
            &|| false,
            &shown_to,
        )
        .unwrap();
        assert!(
            shown.lock().unwrap()[0].contains("WDJB-MJHT"),
            "the code the person types"
        );
        let user = saw(&seen, "/copilot_internal/user");
        assert_eq!(user.len(), 1);
        assert_eq!(user[0].header("authorization"), Some("Bearer gho_1"));
        assert_eq!(
            user[0].header("x-github-api-version"),
            Some(USER_API_VERSION)
        );
        assert_eq!(
            login.api_base, "https://api.individual.githubcopilot.com",
            "no trailing slash"
        );
        assert_eq!(login.account.as_deref(), Some("octocat"));
        assert_eq!(
            (login.site.as_str(), login.expires_at_ms),
            (base.as_str(), None)
        );
        assert!(!login.needs_refresh(crate::model::time::now_ms()));
    }

    #[test]
    fn a_copilot_sign_in_ends_without_copilot_and_goes_on_when_github_does_not_say() {
        let (base, _) = http_server(|ask| match ask.path() {
            "/login/oauth/access_token" => {
                Answer::ok(&serde_json::json!({ "access_token": "gho_2" }))
            }
            "/copilot_internal/user" => {
                Answer::ok(&serde_json::json!({ "login": "octocat", "chat_enabled": false }))
            }
            _ => Answer::status(
                200,
                r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
            ),
        });
        let urls = row("github-copilot").unwrap().urls(None).at(&base);
        let fault = sign_in(
            row("github-copilot").unwrap(),
            &urls,
            &app("Iv1.ours"),
            &fast(),
            &|| false,
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(
            fault,
            Fault::Again("This GitHub account does not have GitHub Copilot access. It needs an active Copilot subscription or a seat assigned by an organization.".into())
        );
        let (base, _) = http_server(|ask| match ask.path() {
            "/login/oauth/access_token" => {
                Answer::ok(&serde_json::json!({ "access_token": "gho_3" }))
            }
            "/copilot_internal/user" => Answer::status(503, "busy"),
            _ => Answer::status(
                200,
                r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
            ),
        });
        let urls = row("github-copilot").unwrap().urls(None).at(&base);
        let login = sign_in(
            row("github-copilot").unwrap(),
            &urls,
            &app("Iv1.ours"),
            &fast(),
            &|| false,
            &|_| {},
        )
        .unwrap();
        assert_eq!(
            (login.api_base.as_str(), login.account.as_deref()),
            (base.as_str(), None),
            "a failed lookup keeps the default API"
        );
    }

    fn app(id: &str) -> App<'_> {
        App {
            id,
            secret: None,
            host: None,
        }
    }
}
