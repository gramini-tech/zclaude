//! The owner's sign-in to Google Drive, which gives cdeck a folder of its own there and nothing else of it.

use std::path::Path;

use serde_json::{Value, json};

use super::google_sign_in::{self, Asks, Running};
use super::oauth::Fault;
use super::oauth::http::{self, CALL, Request};
use super::oauth::login::Tokens;
use crate::fleet::drive::{Served, SignIn};
use crate::fleet::google::Program;
use crate::model::env::Env;
use crate::model::jwt;
use crate::model::paths::Home;
use crate::model::store::{Read, read_json, write_json_atomic};
use crate::model::time::now_ms;

/// The one part of Drive that is asked for.
const FOLDER: &str = "https://www.googleapis.com/auth/drive.appdata";
/// The folder, for as long as the owner lets cdeck have it.
const LASTING: Asks = Asks {
    scope: "openid email https://www.googleapis.com/auth/drive.appdata",
    how: &[("access_type", "offline"), ("prompt", "consent")],
};
/// Where the program that Google knows cdeck as is published, so that another one is a change of
/// this file.
const PROGRAM: &str = "https://gramini.com/cdeck/google-oauth.json";
const PROGRAM_KEPT_MS: i64 = 86_400_000;

/// The program as it was published last, and when that was read.
fn cached(at: &Path) -> Option<(Served, i64)> {
    let Read::Json(kept) = read_json(at) else {
        return None;
    };
    let read_ms = kept.get("read_ms")?.as_i64()?;
    let program = serde_json::from_value(kept.get("program")?.clone()).ok()?;
    Some((program, read_ms))
}

/// The program that the owner names for themselves, else the published one.
fn program(home: &Home, env: &Env) -> Result<Served, Fault> {
    let own = env.pick("CDECK_GOOGLE_CLIENT_ID");
    if let Some((id, secret)) = own.zip(env.pick("CDECK_GOOGLE_CLIENT_SECRET")) {
        return Ok(Served::by_google(Program::of(id, secret)));
    }
    let at = home.fleet().join("google-oauth.json");
    let (kept, read_ms) = cached(&at).unzip();
    let is_new = read_ms.is_some_and(|read_ms| now_ms() - read_ms < PROGRAM_KEPT_MS);
    if let Some(kept) = kept.clone().filter(|_| is_new) {
        return Ok(kept);
    }
    let published = published(env.pick("CDECK_GOOGLE_CLIENT_URL").unwrap_or(PROGRAM));
    if let Ok(program) = &published {
        let kept = json!({ "read_ms": now_ms(), "program": program });
        if let Err(why) = write_json_atomic(&at, &kept, 0o600) {
            tracing::warn!(%why, "the program for Google was not kept");
        }
    }
    published.or_else(|why| kept.ok_or(why))
}

fn published(url: &str) -> Result<Served, Fault> {
    let answer = http::send(&Request::get(url, &[]), CALL)?;
    let program = answer.json().filter(|_| answer.ok());
    let program = program.and_then(|program| serde_json::from_value(program).ok());
    program.ok_or_else(|| Fault::Later(format!("{url} does not say which program asks Google.")))
}

/// The lasting sign-in that `tokens` are, where the folder was allowed.
fn lasting(tokens: Tokens, program: Served) -> Result<SignIn, Fault> {
    let scope = tokens.scope.unwrap_or_default();
    let is_allowed = scope.split(' ').any(|one| one == FOLDER);
    let not = || {
        let why = "Google Drive was not allowed. Sign in again and tick the box for it.";
        Fault::Again(why.to_owned())
    };
    is_allowed.then_some(()).ok_or_else(not)?;
    let who = tokens.id_token.as_deref().and_then(jwt::payload);
    let email = who.as_ref().and_then(|who| who.get("email")?.as_str());
    let once = || Fault::Again("Google gave no lasting sign-in. Sign in again.".to_owned());
    Ok(SignIn {
        refresh_token: tokens.refresh_token.ok_or_else(once)?,
        email: email.unwrap_or_default().to_owned(),
        client: program.client,
        api: program.api,
    })
}

/// Begin a sign-in, with which `then` goes on.
pub fn start(
    home: &Home,
    env: &Env,
    then: impl FnOnce(SignIn) -> Result<Value, String> + Send + 'static,
) -> Value {
    let (home, env) = (home.clone(), env.clone());
    let signs_in = move |running: &Running| {
        let program = program(&home, &env)?;
        lasting(running.signs_in(&program.client, &LASTING)?, program)
    };
    google_sign_in::start(signs_in, then)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_without_the_folder_or_for_one_hour_alone_is_none() {
        let program = || Served::by_google(Program::of("c", "s"));
        let given = |scope: &str, lasts: Option<&str>| Tokens {
            scope: Some(scope.to_owned()),
            refresh_token: lasts.map(ToOwned::to_owned),
            ..Tokens::default()
        };
        assert!(lasting(given(LASTING.scope, Some("r")), program()).is_ok());
        assert!(lasting(given("openid email", Some("r")), program()).is_err());
        assert!(lasting(given(LASTING.scope, None), program()).is_err());
        assert!(LASTING.scope.ends_with(FOLDER));
    }
}
