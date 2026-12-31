//! The program that Google knows cdeck as: the owner's own, or the one that is published for all.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::oauth::Fault;
use super::oauth::http::{self, CALL, Request};
use crate::fleet::google::Program;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{Read, read_json, write_json_atomic};
use crate::model::time::now_ms;

/// Where the program that Google knows cdeck as is published, so that another one is a change of
/// this file. Google does not count the secret of such a program as one.
const PROGRAM: &str = "https://gramini.com/zclaude/google-oauth.json";
const PROGRAM_KEPT_MS: i64 = 86_400_000;

/// The program as it was published last, and when that was read.
fn cached(home: &Home) -> (PathBuf, Option<(Program, i64)>) {
    let at = home.fleet().join("google-oauth.json");
    let Read::Json(kept) = read_json(&at) else {
        return (at, None);
    };
    let read_ms = kept.get("read_ms").and_then(Value::as_i64);
    let program = kept.get("program").cloned();
    let program = program.and_then(|program| serde_json::from_value(program).ok());
    (at, program.zip(read_ms))
}

/// The program that the owner names for themselves, else the published one.
pub(super) fn program(home: &Home, env: &Env) -> Result<Program, Fault> {
    let own = env.pick("CDECK_GOOGLE_CLIENT_ID");
    if let (Some(id), Some(secret)) = (own, env.pick("CDECK_GOOGLE_CLIENT_SECRET")) {
        return Ok(Program {
            client_id: id.to_owned(),
            client_secret: secret.to_owned(),
            auth_uri: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_uri: "https://oauth2.googleapis.com/token".to_owned(),
            revoke_uri: Some("https://oauth2.googleapis.com/revoke".to_owned()),
        });
    }
    let (at, cached) = cached(home);
    let (kept, read_ms) = cached.unzip();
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

fn published(url: &str) -> Result<Program, Fault> {
    let answer = http::send(&Request::get(url, &[]), CALL)?;
    let program = answer.json().filter(|_| answer.ok());
    let program = program.and_then(|program| serde_json::from_value(program).ok());
    program.ok_or_else(|| Fault::Later(format!("{url} does not say which program asks Google.")))
}
