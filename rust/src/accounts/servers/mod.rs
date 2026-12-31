//! Signing in to MCP servers that want to know who asks. The daemon does it and keeps the login for
//! all machines of the fleet; a session asks it for the token of the moment. Which logins other programs have is not looked at.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::accounts::login_flow::{self, Running, ended};
use crate::accounts::oauth::Fault;
use crate::fleet::entries::{Key, Kind};
use crate::model::api::{ApiError, Call, Ctx, ErrorKind, Reply};
use crate::model::paths::{Home, hex};
use crate::native::mcp::{Given, Need};

mod client;
mod discover;
mod door;
pub mod grant;

use grant::Screen;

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
#[must_use]
pub fn kept_at(server: &str) -> Key {
    let digest = Sha256::digest(server.as_bytes());
    Kind::McpLogin.of(hex(digest.get(..12).unwrap_or_default()))
}

fn look(home: &Home, server: &str) -> Result<Value, Fault> {
    let kept = grant::kept(home, &kept_at(server))?;
    let kept = kept.as_ref();
    Ok(json!({
        "signedIn": kept.is_some_and(|(held, grant)| grant::is_signed_in(held, grant)),
        "scope": kept.and_then(|(_, grant)| grant.scope.clone()),
        "flow": login_flow::view(&key(server)),
    }))
}

fn start(home: &Home, server: String, given: Given) -> Value {
    let home = home.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let key = key(&server);
    let (id, started_at_ms) = login_flow::open(&key, Running::Ours(Arc::clone(&stop)));
    std::thread::spawn(move || {
        let kept = grant::kept(&home, &kept_at(&server)).ok().flatten();
        let held = kept.map(|(_, grant)| grant);
        let screen = Screen {
            show: &|url| login_flow::shown(&key, id, url, None),
            is_left: &|| stop.load(Ordering::Relaxed),
        };
        let signed = grant::sign_in(&server, &given, held.as_ref(), &screen);
        // Cancelled or replaced while it waited: nothing is kept.
        if !login_flow::judging(&key, id) {
            return;
        }
        let kept = signed.and_then(|grant| grant::keep(&home, &kept_at(&server), &grant));
        let result = match kept {
            Ok(()) => json!({ "ok": true }),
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
pub fn step(home: &Home, step: Step) -> Reply {
    let upstream = |why: Fault| ApiError::new(ErrorKind::Upstream, why.to_string());
    match step {
        Step::Look { url } => look(home, &url).map_err(upstream),
        Step::Start { url, given } => Ok(start(home, url, given)),
        Step::Code { url, code } => login_flow::paste(&key(&url), &code),
        Step::Cancel { url } => Ok(login_flow::cancel(&key(&url))),
        Step::Logout { url } => {
            login_flow::cancel(&key(&url));
            let removed = grant::end(home, &kept_at(&url)).map_err(upstream)?;
            Ok(json!({ "removed": removed }))
        }
        Step::Token(need) => grant::token(home, &kept_at(&need.url), &need)
            .map(|token| json!({ "token": token }))
            .map_err(upstream),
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
        Ok(wanted) => step(ctx.home, wanted),
        Err(error) => Err(ApiError::invalid(error.to_string())),
    })
}

#[cfg(test)]
mod tests;
