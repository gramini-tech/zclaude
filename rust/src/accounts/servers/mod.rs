//! Signing in to MCP servers that want to know who asks. The daemon does it, keeps the login and
//! renews it, since a login that two programs renew is lost to both; a session asks it for the
//! token of the moment. Which logins other programs have is not looked at.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::accounts::login_flow::{self, Running, ended};
use crate::accounts::oauth::Fault;
use crate::accounts::oauth::store::Spot;
use crate::accounts::support;
use crate::model::api::{ApiError, Call, Ctx, ErrorKind, Reply};
use crate::model::env::Env;
use crate::model::paths::{Home, hex};
use crate::native::mcp::{Given, Need};

mod client;
mod discover;
mod door;
mod grant;

use grant::{Grant, Screen};

/// What is wanted of the login to one server.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// How it stands, and the sign-in that is under way.
    Look {
        url: String,
    },
    Start {
        url: String,
        #[serde(default)]
        given: Given,
    },
    /// The address that the browser ended on, where it could not reach this machine.
    Code {
        url: String,
        code: String,
    },
    Cancel {
        url: String,
    },
    Logout {
        url: String,
    },
    /// The token of the moment: only a session's worker is told one.
    Token(Need),
}

/// By this name a sign-in is followed; no account's name has a colon.
fn key(server: &str) -> String {
    format!("{}{server}", login_flow::SERVER)
}

/// Where the login to `server` is kept.
fn spot(home: &Home, server: &str) -> Spot {
    let digest = Sha256::digest(server.as_bytes());
    let name = hex(digest.get(..12).unwrap_or_default());
    Spot {
        account: format!("mcp:{name}"),
        file: home.root().join("mcp").join(format!("{name}.json")),
    }
}

fn held(home: &Home, env: &Env, server: &str) -> Option<Grant> {
    let found = spot(home, server).load(env, &support::keychain());
    found.unwrap_or_else(|why| {
        tracing::warn!(server, why, "a login is not read");
        None
    })
}

fn look(home: &Home, env: &Env, server: &str) -> Value {
    let grant = held(home, env, server);
    json!({
        "signedIn": grant.as_ref().is_some_and(grant::is_signed_in),
        "scope": grant.as_ref().and_then(|grant| grant.scope.clone()),
        "flow": login_flow::view(&key(server)),
    })
}

fn start(home: &Home, env: &Env, server: String, given: Given) -> Value {
    let (home, env) = (home.clone(), env.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let key = key(&server);
    let (id, started_at_ms) = login_flow::open(&key, Running::Ours(Arc::clone(&stop)));
    std::thread::spawn(move || {
        let grant = held(&home, &env, &server);
        let screen = Screen {
            show: &|url| login_flow::shown(&key, id, url, None),
            is_left: &|| stop.load(Ordering::Relaxed),
        };
        let signed = grant::sign_in(&server, &given, grant.as_ref(), &screen);
        // Cancelled or replaced while it waited: nothing is kept.
        if !login_flow::judging(&key, id) {
            return;
        }
        let kept = signed.and_then(|grant| {
            let saved = spot(&home, &server).save(&grant, &env, &support::keychain());
            saved.map_err(Fault::Later)
        });
        let result = match kept {
            Ok(_) => json!({ "ok": true }),
            Err(why) => ended(&why.to_string()),
        };
        login_flow::done(&key, id, result);
    });
    json!({ "state": "waiting", "startedAtMs": started_at_ms })
}

/// Do one step of a login. Blocks while a server or its service is asked.
///
/// # Errors
///
/// The step makes no sense now, or a token cannot be told at the moment.
pub fn step(home: &Home, env: &Env, step: Step) -> Reply {
    match step {
        Step::Look { url } => Ok(look(home, env, &url)),
        Step::Start { url, given } => Ok(start(home, env, url, given)),
        Step::Code { url, code } => {
            let call = Call::new("POST", "mcp/login", json!({ "code": code }));
            login_flow::paste(&key(&url), &call)
        }
        Step::Cancel { url } => Ok(login_flow::cancel(&key(&url))),
        Step::Logout { url } => {
            login_flow::cancel(&key(&url));
            Ok(json!({ "removed": grant::end(&spot(home, &url), env) }))
        }
        Step::Token(need) => grant::token(&spot(home, &need.url), env, &need)
            .map(|token| json!({ "token": token }))
            .map_err(|why| ApiError::new(ErrorKind::Upstream, why.to_string())),
    }
}

/// `POST mcp/login`: the same for a person's surface, which is never told a token.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    if (call.method.as_str(), call.path.as_str()) != ("POST", "mcp/login") {
        return None;
    }
    let read = serde_json::from_value::<Step>(call.body.clone());
    Some(match read {
        Ok(Step::Token(_)) => Err(ApiError::invalid("A token is told only to a session.")),
        Ok(wanted) => step(ctx.home, ctx.env, wanted),
        Err(error) => Err(ApiError::invalid(error.to_string())),
    })
}

#[cfg(test)]
mod tests;
