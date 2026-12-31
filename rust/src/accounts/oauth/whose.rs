//! Whose account a sign-in landed on, as each company says it.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use super::claude::{self, Claude};
use super::exchange::Issued;
use super::http::{self, CALL, Reply, Request};
use super::pkce;
use super::{Fault, Refresh, Row, Urls};

/// `OpenAI`'s token-sharing scope: a sign-in that ends without it is not a `ChatGPT` login.
const TOKEN_SHARING: &str = "chatgpt.tokens.use.direct";
/// Where `OpenAI`'s id token carries the account.
const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";
/// Google's scope for the plan: a sign-in that ends without it cannot use it.
pub(super) const PER_USER_QUOTA: &str =
    "https://www.googleapis.com/auth/generative-language.peruserquota";
/// How far this machine's clock may be ahead of the one that wrote an id token, in seconds.
const LEEWAY_SECS: i64 = 60;
/// The API version GitHub's Copilot API is asked with on a user lookup (OpenCode, 24 Dec 2026).
pub(super) const USER_API_VERSION: &str = "2025-04-01";

/// The account of a sign-in, and where its requests go.
pub(super) struct Who {
    pub account: Option<String>,
    pub api_base: String,
    pub claude: Option<Claude>,
}

impl Who {
    fn at(urls: &Urls, account: Option<String>) -> Self {
        Self {
            account,
            api_base: urls.api_base.clone(),
            claude: None,
        }
    }
}

/// Whose it is, or why the sign-in counts for nothing.
pub(super) fn whose(row: &Row, urls: &Urls, nonce: &str, issued: &Issued) -> Result<Who, Fault> {
    match row.refresh {
        Refresh::None => copilot(row, urls, issued),
        Refresh::Resource => openai(row, nonce, issued).map(|account| Who::at(urls, Some(account))),
        Refresh::Dpop => google(row, nonce, issued).map(|account| Who::at(urls, Some(account))),
        Refresh::Json => claude::whose(urls, issued).map(|(account, claude)| Who {
            claude: Some(claude),
            ..Who::at(urls, Some(account))
        }),
        Refresh::ClientId | Refresh::Redirect => Ok(Who::at(urls, None)),
    }
}

/// The clients whose last sign-in brought no refresh token: Google sends one only when the person
/// has just allowed the app, so the next one asks them to.
static WANT_CONSENT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) fn asks_consent(client_id: &str) -> bool {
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

/// What GitHub says of the person. A failed lookup says nothing (the company's hiccup is no
/// denial).
fn github_user(row: &Row, urls: &Urls, token: &str) -> Result<Value, Fault> {
    let user = urls.user.as_deref();
    let user = user.ok_or_else(|| Fault::Needs(format!("{} has no user endpoint.", row.label)))?;
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("x-github-api-version", USER_API_VERSION),
    ];
    let reply = http::send(&Request::get(user, &headers), CALL);
    let reply = reply.ok().filter(Reply::ok);
    Ok(reply.and_then(|reply| reply.json()).unwrap_or_default())
}

/// Whether Copilot is on for the account, which an explicit "no" ends the sign-in on.
fn has_copilot(user: &Value) -> Result<(), Fault> {
    let flag = |name: &str| user.get(name).and_then(Value::as_bool);
    let why = match (flag("chat_enabled"), flag("can_signup_for_limited")) {
        (Some(false), Some(true)) => {
            "This GitHub account is not signed up for GitHub Copilot. Sign up for Copilot Free at https://github.com/features/copilot/plans and sign in again."
        }
        (Some(false), _) => {
            "This GitHub account does not have GitHub Copilot access. It needs an active Copilot subscription or a seat assigned by an organization."
        }
        _ => return Ok(()),
    };
    Err(Fault::Again(why.to_owned()))
}

/// GitHub's `copilot_internal/user`: whether Copilot is on for this account, and which API
/// serves it.
fn copilot(row: &Row, urls: &Urls, issued: &Issued) -> Result<Who, Fault> {
    let token = issued.tokens.access_token.as_deref().unwrap_or_default();
    let user = github_user(row, urls, token)?;
    has_copilot(&user)?;
    let account = user.get("login").and_then(Value::as_str);
    let api = user.pointer("/endpoints/api").and_then(Value::as_str);
    let api = api.map(|api| api.trim().trim_end_matches('/'));
    let api = api.filter(|api| !api.is_empty());
    Ok(Who {
        account: account.map(str::to_owned),
        api_base: api.unwrap_or(&urls.api_base).to_owned(),
        claude: None,
    })
}

/// Whether the person left the box for `wanted` ticked.
fn granted(issued: &Issued, wanted: &str) -> bool {
    let scope = issued.tokens.scope.as_deref().unwrap_or_default();
    scope.split(' ').any(|granted| granted == wanted)
}

fn no_account(row: &Row) -> Fault {
    let label = row.label;
    Fault::Again(format!(
        "The {label} ID token names no account. Sign in again."
    ))
}

/// `OpenAI`'s id token says which `ChatGPT` account this is. It is read without a signature
/// check (no JOSE verifier is in this crate): it came from `OpenAI`'s endpoint over TLS, with
/// this sign-in's nonce in it, and a request also carries its access token.
fn openai(row: &Row, nonce: &str, issued: &Issued) -> Result<String, Fault> {
    let shares = granted(issued, TOKEN_SHARING).then_some(());
    shares.ok_or_else(|| {
        Fault::Again(format!(
            "The {} sign-in finished without token sharing. Sign in again and allow it, or use an API key.",
            row.label
        ))
    })?;
    let claims = id_claims(row, issued, nonce)?;
    let auth = claims.get(OPENAI_AUTH_CLAIM);
    let account = auth.and_then(|auth| auth.get("chatgpt_account_id"));
    let account = account.and_then(Value::as_str).filter(|id| !id.is_empty());
    account.map(str::to_owned).ok_or_else(|| no_account(row))
}

/// What an id token says, when it is this sign-in's.
fn id_claims(row: &Row, issued: &Issued, nonce: &str) -> Result<Value, Fault> {
    let label = row.label;
    let id_token = issued.tokens.id_token.as_deref().ok_or_else(|| {
        Fault::Again(format!(
            "{label} did not return an ID token. Sign in again."
        ))
    })?;
    let claims = pkce::jwt_payload(id_token).ok_or_else(|| {
        Fault::Later(format!("{label} returned an ID token that cannot be read."))
    })?;
    let is_ours = claims.get("nonce").and_then(Value::as_str) == Some(nonce);
    is_ours.then_some(claims).ok_or_else(|| {
        Fault::Again(format!(
            "The {label} ID token belongs to another sign-in attempt. Sign in again."
        ))
    })
}

/// Google's id token says whose account this is. It is read as `OpenAI`'s is; besides, it has to be
/// Google's, for this app, and in date.
fn google(row: &Row, nonce: &str, issued: &Issued) -> Result<String, Fault> {
    let label = row.label;
    consent_wanted(&issued.client_id, issued.tokens.refresh_token.is_none());
    let lasts = issued.tokens.refresh_token.as_ref();
    lasts.ok_or_else(|| {
        Fault::Again(format!(
            "{label} gave no lasting sign-in. Sign in again: it then asks you to allow it anew."
        ))
    })?;
    let has_plan = granted(issued, PER_USER_QUOTA).then_some(());
    has_plan.ok_or_else(|| {
        Fault::Again(format!(
            "The {label} sign-in finished without the use of your plan. Sign in again and leave that box ticked."
        ))
    })?;
    let claims = id_claims(row, issued, nonce)?;
    google_account(row, &issued.client_id, &claims)
}

fn google_account(row: &Row, client_id: &str, claims: &Value) -> Result<String, Fault> {
    let text = |name: &str| claims.get(name).and_then(Value::as_str).unwrap_or_default();
    let issuer = text("iss");
    let is_google = issuer == row.issuer || row.issuer.strip_prefix("https://") == Some(issuer);
    let now = crate::model::time::now_ms() / 1000;
    let until = claims.get("exp").and_then(Value::as_i64).unwrap_or(0);
    if !is_google || text("aud") != client_id || until + LEEWAY_SECS < now {
        return Err(Fault::Again(format!(
            "The {} ID token is not for this app, or out of date. Sign in again.",
            row.label
        )));
    }
    let email = Some(text("email")).filter(|email| !email.is_empty());
    email.map(str::to_owned).ok_or_else(|| no_account(row))
}
