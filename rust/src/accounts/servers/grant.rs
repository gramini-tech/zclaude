//! A login to an MCP server: the code that it is exchanged for, its renewal and its end.

use serde::{Deserialize, Serialize};

use super::client::{Client, known};
use super::discover::find;
use super::door::{Door, with_scope};
use crate::accounts::oauth::http::{CALL, Reply, send};
use crate::accounts::oauth::issuer::Issuer;
use crate::accounts::oauth::login::Tokens;
use crate::accounts::oauth::refusal::Refusal;
use crate::accounts::oauth::store::Spot;
use crate::accounts::oauth::{Fault, Options};
use crate::accounts::support;
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::time::now_ms;
use crate::native::mcp::{Given, Need};

/// A token that has less than this left is renewed first.
const SOON_MS: i64 = 30_000;

/// A login, as it is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub server: String,
    pub issuer: String,
    resource: String,
    token_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoke_url: Option<String>,
    client: Client,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Rights that the server has asked for since: the next sign-in asks for them too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wanted: Option<String>,
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

/// Whether the token of `grant` is worth a try.
fn is_good(grant: &Grant, refused: Option<&str>) -> bool {
    refused != Some(grant.access_token.as_str())
        && grant.expires_at_ms.is_none_or(|at| now_ms() + SOON_MS < at)
}

/// `grant` with the tokens that it was given; what is left out stays as it was.
fn with(grant: Grant, tokens: Tokens) -> Grant {
    let lasts = tokens.expires_in.and_then(|s| i64::try_from(s).ok());
    Grant {
        access_token: tokens.access_token.unwrap_or_default(),
        refresh_token: tokens.refresh_token.or(grant.refresh_token),
        scope: tokens.scope.or(grant.scope),
        expires_at_ms: lasts.map(|s| now_ms().saturating_add(s.saturating_mul(1000))),
        ..grant
    }
}

/// `grant` when it lets nobody in any more. It keeps the client, so that the next sign-in
/// registers no other one.
fn ended(grant: Grant) -> Grant {
    Grant {
        access_token: String::new(),
        refresh_token: None,
        expires_at_ms: Some(0),
        ..grant
    }
}

/// The person at their browser.
pub struct Screen<'a> {
    /// Show them this address.
    pub show: &'a dyn Fn(&str),
    /// Whether they gave up.
    pub is_left: &'a dyn Fn() -> bool,
}

/// Sign in to `server` in the person's browser. `held` is the login from before.
///
/// # Errors
///
/// The server has no sign-in, or it was not finished.
pub fn sign_in(
    server: &str,
    given: &Given,
    held: Option<&Grant>,
    screen: &Screen<'_>,
) -> Result<Grant, Fault> {
    let door = find(server, given.auth_server_metadata_url.as_deref())?;
    let same = held.filter(|held| held.issuer == door.issuer && held.resource == door.resource);
    let (flow, client) = known(&door, given, same.map(|held| &held.client))?;
    let flow = flow.answered_by(Issuer {
        name: door.issuer.clone(),
        is_named: door.is_named,
    });
    let scope = given.scopes.clone().or_else(|| door.scope.clone());
    let more = held.and_then(|held| held.wanted.as_deref());
    let scope = with_scope(&scope.unwrap_or_default(), more.unwrap_or_default());
    let extra = [("resource", door.resource.as_str())];
    (screen.show)(&flow.url(&door.authorize, &client.id, &scope, &extra)?);
    let (redirect, verifier) = (flow.redirect.clone(), flow.pkce.verifier.clone());
    flow.wait(&Options::default(), screen.is_left, |callback| {
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", &*callback.code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("resource", &door.resource),
        ];
        let tokens = exchanged(&door, &client, &fields)?;
        Ok(with(blank(server, door, client, scope), tokens))
    })
}

/// The tokens for a code.
fn exchanged(door: &Door, client: &Client, fields: &[(&str, &str)]) -> Result<Tokens, Fault> {
    let reply = send(&client.asks(&door.token, fields), CALL)?;
    Tokens::from_reply(&reply).ok_or_else(|| {
        let why = Refusal::of(&reply).text(reply.status);
        Fault::Again(format!("{} gave no login: {why}.", door.issuer))
    })
}

/// A login without its tokens.
fn blank(server: &str, door: Door, client: Client, scope: String) -> Grant {
    Grant {
        server: server.to_owned(),
        issuer: door.issuer,
        resource: door.resource,
        token_url: door.token,
        revoke_url: door.revoke,
        client,
        scope: (!scope.is_empty()).then_some(scope),
        wanted: None,
        access_token: String::new(),
        refresh_token: None,
        expires_at_ms: None,
    }
}

/// Renew a login. One that the service has ended for good comes back as such.
fn renewed(held: Grant) -> Result<Grant, Fault> {
    let fields = |token| {
        [
            ("grant_type", "refresh_token"),
            ("refresh_token", token),
            ("resource", held.resource.as_str()),
        ]
    };
    let token = held.refresh_token.as_deref();
    let asked = token.map(|token| held.client.asks(&held.token_url, &fields(token)));
    let reply = asked.map(|request| send(&request, CALL)).transpose()?;
    match reply {
        Some(reply) => after(held, &reply),
        None => Ok(ended(held)),
    }
}

/// A login after its service has answered to a refresh.
fn after(held: Grant, reply: &Reply) -> Result<Grant, Fault> {
    match Tokens::from_reply(reply) {
        Some(tokens) => Ok(with(held, tokens)),
        None => refused(held, &Refusal::of(reply), reply.status),
    }
}

/// A login that was not renewed: over for good, or good again when the service is.
fn refused(held: Grant, refusal: &Refusal, status: u16) -> Result<Grant, Fault> {
    let why = refusal.text(status);
    tracing::info!(server = %held.server, %why, "a login was not renewed");
    let is_final = refusal.is_final(status);
    let issuer = held.issuer.clone();
    is_final
        .then(|| ended(held))
        .ok_or_else(|| Fault::Later(format!("{issuer} did not renew the login: {why}")))
}

/// How a login stands to what a session needs.
enum Stands {
    /// This can be told: the token, or that the person has to sign in.
    Told(Option<String>),
    /// It has to change first.
    Old(Box<Grant>),
}

fn stands(spot: &Spot, env: &Env, need: &Need) -> Result<Stands, Fault> {
    let held = spot.load::<Grant>(env, &support::keychain());
    Ok(match held.map_err(Fault::Later)? {
        None => Stands::Told(None),
        Some(held) if need.scope.is_none() && is_good(&held, need.refused.as_deref()) => {
            Stands::Told(Some(held.access_token))
        }
        Some(held) => Stands::Old(Box::new(held)),
    })
}

/// A token for the server whose login is kept at `spot`; `None` when the person has to sign in.
///
/// # Errors
///
/// It cannot be told now; the message says why.
pub fn token(spot: &Spot, env: &Env, need: &Need) -> Result<Option<String>, Fault> {
    if let Stands::Told(token) = stands(spot, env, need)? {
        return Ok(token);
    }
    let turn = Lock::acquire(&spot.file.with_extension("lock"), Policy::CREDENTIALS);
    let _turn = turn.map_err(|e| Fault::Later(e.to_string()))?;
    // Somebody else may have renewed it while this waited.
    match stands(spot, env, need)? {
        Stands::Told(token) => Ok(token),
        Stands::Old(held) => newer(spot, env, *held, need),
    }
}

/// Change a login that does not do, and keep what came of it.
fn newer(spot: &Spot, env: &Env, held: Grant, need: &Need) -> Result<Option<String>, Fault> {
    let next = match &need.scope {
        // Rights that are missing are given by a new sign-in only.
        Some(more) => Grant {
            wanted: Some(with_scope(held.scope.as_deref().unwrap_or_default(), more)),
            ..held
        },
        None => renewed(held)?,
    };
    // The old one is dead there: what cannot be written is still good for this once.
    if let Err(why) = spot.save(&next, env, &support::keychain()) {
        tracing::error!(server = %next.server, %why, "a login could not be saved");
    }
    let is_told = need.scope.is_none() && !next.access_token.is_empty();
    Ok(is_told.then_some(next.access_token))
}

/// Whether a kept login still lets anybody in.
#[must_use]
pub fn is_signed_in(grant: &Grant) -> bool {
    !grant.access_token.is_empty() && (grant.refresh_token.is_some() || is_good(grant, None))
}

/// End a login, at the service too where it takes that.
pub fn end(spot: &Spot, env: &Env) -> Vec<&'static str> {
    let kc = support::keychain();
    if let Ok(Some(held)) = spot.load::<Grant>(env, &kc)
        && let Some(at) = &held.revoke_url
    {
        let token = held.refresh_token.as_ref().unwrap_or(&held.access_token);
        if let Err(why) = send(&held.client.asks(at, &[("token", token)]), CALL) {
            tracing::info!(server = %held.server, %why, "the service was not told of a sign-out");
        }
    }
    spot.forget(env, &kc)
}
