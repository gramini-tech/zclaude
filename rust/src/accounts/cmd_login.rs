//! `cdeck account login <name>` and `logout <name>`: a sign-in to a subscription runs in the daemon
//! and is followed here, a Z.ai profile takes the key flow (zai/), any other account what its
//! provider declares (`cmd_model`). Each is done once for the whole fleet.

use crate::model::api::Client;
use crate::model::cli::{self, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::Value;

use crate::accounts::{client, cmd_model};
use crate::providers::AuthKind;

/// Sign a profile in, given its record as the daemon keeps it.
pub fn sign_in(record: &Value, parsed: &Parsed, env: &Env, client: &Client) -> Outcome {
    let name = client::text(record, "name");
    let Some((provider, scheme)) = cmd_model::scheme_of(record) else {
        return Ok(exit::OK);
    };
    match scheme.kind {
        AuthKind::MintedKey => crate::accounts::zai::sign_in(&name, parsed, env, client),
        AuthKind::ApiKey => cmd_model::sign_in_key(&name, provider, scheme, parsed, env, client),
        AuthKind::SubscriptionOAuth => {
            if let Some(bound) = record.get("boundTo").and_then(Value::as_str) {
                cli::info(&format!("\"{name}\" is for {bound}."));
            }
            cmd_model::sign_in_subscription(&name, parsed, client)
        }
        AuthKind::VendorProgram => {
            let program = scheme.label();
            cli::info(&format!("\"{name}\" uses {program}: sign that command in."));
            Ok(exit::OK)
        }
        AuthKind::NoAuth => Ok(exit::OK),
    }
}

/// What the daemon made of a sign-in, said; a refused one is the exit code of a failed login.
pub(crate) fn ended(name: &str, finished: &Value) -> i32 {
    if finished.get("ok") == Some(&Value::Bool(true)) {
        cli::success(&format!(
            "\"{name}\" is signed in as {}.",
            client::text(finished, "as")
        ));
        return exit::OK;
    }
    // Exit code rather than a thrown error: the browser flow succeeded and the message is the story.
    cli::warn(&format!("Refused: {}.", client::text(finished, "why")));
    if let Some(fix) = finished.get("fix").and_then(Value::as_str) {
        cli::info(&format!("  {fix}"));
    }
    let state = if finished.get("hadLogin") == Some(&Value::Bool(true)) {
        format!("\"{name}\" still holds the login it had.")
    } else {
        format!("\"{name}\" is signed out, as it was.")
    };
    cli::info(&format!("  Nothing was changed; {state}"));
    exit::AUTH
}

/// `cdeck account login <name>`.
pub fn login(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let record = client::profile(
        &client,
        parsed.arg(1).unwrap_or_default(),
        Some("be signed in to; it has no login"),
    )?;
    sign_in(&record, parsed, env, &client)
}

/// `cdeck account logout <name>`.
pub fn logout(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let name = parsed.arg(1).unwrap_or_default();
    let record = client::profile(&client, name, Some("be signed out; it has no login"))?;
    cmd_model::sign_out(name, &record, &client)
}
