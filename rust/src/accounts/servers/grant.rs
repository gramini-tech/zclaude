//! A login to an MCP server: the code that it is exchanged for, its renewal and its end.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::{Client, known};
use super::discover::find;
use super::door::{Door, with_scope};
use crate::accounts::oauth::http::{CALL, Reply, send};
use crate::accounts::oauth::issuer::Issuer;
use crate::accounts::oauth::login::Refused;
use crate::accounts::oauth::login::Tokens;
use crate::accounts::oauth::refusal::Refusal;
use crate::accounts::oauth::{Fault, Options};
use crate::fleet::entries::{Key, Login, NEVER};
use crate::fleet::logins::{self, Signed};
use crate::fleet::store::put;
use crate::model::paths::Home;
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

impl Grant {
    /// The login that the store has.
    #[must_use]
    pub fn of(grant: &Value) -> Option<Self> {
        let grant = serde_json::from_value(grant.clone()).ok()?;
        Some(grant).inspect(|grant: &Self| {
            crate::model::logger::keep_out(&grant.access_token);
        })
    }

    #[must_use]
    pub const fn can_be_renewed(&self) -> bool {
        self.refresh_token.is_some()
    }

    /// When its token ends.
    #[must_use]
    pub fn until_ms(&self) -> i64 {
        self.expires_at_ms.unwrap_or(NEVER)
    }

    /// Where it is renewed.
    #[must_use]
    pub fn renewed_at(&self) -> &str {
        &self.token_url
    }

    /// Ask the service for a new login in place of this one.
    ///
    /// # Errors
    ///
    /// It gave none; whether for good, the kind of refusal says.
    pub fn renewed(self) -> Result<Self, Refused> {
        let token = self.refresh_token.clone().unwrap_or_default();
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", &*token),
            ("resource", &*self.resource),
        ];
        let reply = send(&self.client.asks(&self.token_url, &fields), CALL);
        let reply = reply.map_err(|why| Refused::Later(why.to_string()))?;
        match Tokens::from_reply(&reply) {
            Some(tokens) => Ok(with(self, tokens)),
            None => Err(refused(&self, &reply)),
        }
    }
}

/// Why a login was not renewed: it is over for good, or the service is not well.
fn refused(held: &Grant, reply: &Reply) -> Refused {
    let refusal = Refusal::of(reply);
    let why = refusal.text(reply.status);
    let why = format!("{} did not renew the login: {why}", held.issuer);
    if refusal.is_final(reply.status) {
        Refused::Again(why)
    } else {
        Refused::Later(why)
    }
}

/// The login at `key`, and what is known of it.
///
/// # Errors
///
/// The store does not open.
pub fn kept(home: &Home, key: &Key) -> Result<Option<(Login, Grant)>, Fault> {
    let kept = logins::kept(home, key).map_err(|why| Fault::Later(why.to_string()))?;
    Ok(kept.and_then(|kept| {
        let grant = Grant::of(&kept.grant)?;
        Some((kept, grant))
    }))
}

/// Keep `grant` as a new sign-in.
///
/// # Errors
///
/// The store was not written.
pub fn keep(home: &Home, key: &Key, grant: &Grant) -> Result<(), Fault> {
    let later = |why: String| Fault::Later(why);
    let signed = Signed {
        grant: serde_json::to_value(grant).map_err(|why| later(why.to_string()))?,
        until_ms: grant.until_ms(),
        claim: None,
    };
    logins::sign_in(home, key, signed).map_err(|why| later(why.to_string()))
}

/// Write down what became known of a login that stays the same one.
fn noted(home: &Home, key: &Key, login: &Login) {
    if let Err(why) = logins::keep(home, key, login) {
        tracing::warn!(%key, %why, "what is known of a login was not kept");
    }
}

/// A token for the server whose login is at `key`; `None` when the person has to sign in.
///
/// # Errors
///
/// It cannot be told now; the message says why.
pub fn token(home: &Home, key: &Key, need: &Need) -> Result<Option<String>, Fault> {
    let Some((held, grant)) = kept(home, key)? else {
        return Ok(None);
    };
    if let Some(more) = &need.scope {
        // Rights that are missing are given by a new sign-in only, which then asks for them.
        noted(home, key, &wants(held, grant, more));
        return Ok(None);
    }
    let is_good = is_good(&grant, need.refused.as_deref());
    match held.ended {
        Some(_) => Ok(None),
        None if is_good => Ok(Some(grant.access_token)),
        None => newer(home, key, held, &grant),
    }
}

/// The token of a later login than `held`, which has ended where nothing renews it.
fn newer(home: &Home, key: &Key, held: Login, grant: &Grant) -> Result<Option<String>, Fault> {
    if !grant.can_be_renewed() {
        let ended = Some("the server refused it".to_owned());
        noted(home, key, &Login { ended, ..held });
        return Ok(None);
    }
    let newer = logins::newer(home, key, &held).ok_or_else(|| {
        let issuer = &grant.issuer;
        Fault::Later(format!(
            "{issuer} did not renew the login; it is tried again"
        ))
    })?;
    let newer = newer.ended.is_none().then_some(newer);
    Ok(newer.and_then(|newer| Some(Grant::of(&newer.grant)?.access_token)))
}

/// `held` with the rights that the next sign-in asks for too.
fn wants(held: Login, grant: Grant, more: &str) -> Login {
    let wanted = with_scope(grant.scope.as_deref().unwrap_or_default(), more);
    let grant = Grant {
        wanted: Some(wanted),
        ..grant
    };
    let grant = serde_json::to_value(grant).unwrap_or_else(|_| held.grant.clone());
    Login { grant, ..held }
}

/// Whether a kept login still lets anybody in.
#[must_use]
pub fn is_signed_in(held: &Login, grant: &Grant) -> bool {
    held.ended.is_none() && (grant.can_be_renewed() || is_good(grant, None))
}

/// End a login on every machine, at the service too where it takes that. Whether there was one.
///
/// # Errors
///
/// The store was not written.
pub fn end(home: &Home, key: &Key) -> Result<bool, Fault> {
    if let Some((_, held)) = kept(home, key)?
        && let Some(at) = &held.revoke_url
    {
        let token = held.refresh_token.as_ref().unwrap_or(&held.access_token);
        if let Err(why) = send(&held.client.asks(at, &[("token", token)]), CALL) {
            tracing::info!(server = %held.server, %why, "the service was not told of a sign-out");
        }
    }
    put(home, key.clone(), None).map_err(|why| Fault::Later(why.to_string()))
}
