//! `zclaude account login <name>` and `logout <name>`. An Anthropic profile goes
//! through Claude Code's own login with `CLAUDE_CONFIG_DIR` pointed at the
//! profile, which is what keeps the credential out of the default Keychain item;
//! the daemon judges the result and undoes a sign-in that landed on the wrong
//! account. A Z.ai profile takes the key flow (zai/).

use crate::model::api::Client;
use crate::model::cli::{self, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::{Value, json};

use crate::accounts::client;

/// A Google profile's sign-in is its key: replaced with the one in `GEMINI_API_KEY` or typed.
fn sign_in_google(name: &str, parsed: &Parsed, env: &Env, client: &Client) -> Outcome {
    let key = crate::accounts::cmd_add::gemini_key(parsed, env, cli::interactive())?;
    let stored = client.post(
        &format!("profiles/{name}/login"),
        &json!({ "key": {
            "apiKey": key,
            "email": parsed.value("email").unwrap_or_default(),
            "source": "manual",
        }}),
    )?;
    cli::success(&format!(
        "Key {} stored in {} for \"{name}\".",
        cli::mask(&key),
        client::text(&stored, "location")
    ));
    Ok(exit::OK)
}

/// Sign a profile in, given its record as the daemon keeps it.
pub fn sign_in(record: &Value, parsed: &Parsed, env: &Env, client: &Client) -> Outcome {
    let name = client::text(record, "name");
    if client::text(record, "provider") == "zai" {
        return crate::accounts::zai::sign_in(&name, parsed, env, client);
    }
    if client::text(record, "provider") == "google" {
        return sign_in_google(&name, parsed, env, client);
    }
    let bin = crate::accounts::claude_bin::require(env)?;
    let dir = client::text(record, "dir");
    let inherited = crate::launch::envs::overriding_auth_vars(env);
    if !inherited.is_empty() {
        cli::warn(&format!(
            "{} is set in this shell and overrides an account login. Unset it before signing in.",
            inherited.join(", ")
        ));
    }
    if let Some(bound) = record.pointer("/binding/boundTo").and_then(Value::as_str) {
        cli::info(&format!("\"{name}\" is for {bound}."));
    }
    cli::info(&format!(
        "Signing in to \"{name}\". Claude Code will open your browser."
    ));
    // The snapshot comes first: a rollback can only be offered when the login it
    // would restore has actually been read.
    let begun = client.post(
        &format!("profiles/{name}/login"),
        &json!({ "step": "begin" }),
    )?;
    let handle = client::text(&begun, "handle");
    let mut args: Vec<String> = vec!["auth".into(), "login".into()];
    if parsed.flag("sso") {
        args.push("--sso".into());
    }
    if parsed.flag("console") {
        args.push("--console".into());
    }
    if let Some(email) = parsed.value("email") {
        args.push("--email".into());
        args.push(email.to_owned());
    }
    let mut command = crate::accounts::claude_bin::profile_command(&bin, &dir, &[]);
    command.args(&args);
    let code = crate::accounts::claude_bin::run(&mut command)?;
    if code != 0 {
        cli::warn(&format!(
            "`claude auth login` exited with {code}. Run `zclaude account login {name}` to try again."
        ));
        // The sign-in did not finish: the snapshot is simply dropped.
        let _ = client.post(
            &format!("profiles/{name}/login"),
            &json!({ "step": "abandon", "handle": handle }),
        );
        return Ok(code);
    }
    let finished = client.post(
        &format!("profiles/{name}/login"),
        &json!({ "step": "finish", "handle": handle }),
    )?;
    if finished.get("ok") == Some(&Value::Bool(true)) {
        cli::success(&format!(
            "\"{name}\" is signed in as {}.",
            client::text(&finished, "as")
        ));
        return Ok(exit::OK);
    }
    // Undo a sign-in that landed on the wrong account, and say so. Exit code
    // rather than a thrown error: the browser flow succeeded and the message is the story.
    cli::warn(&format!("Refused: {}.", client::text(&finished, "why")));
    if let Some(fix) = finished.get("fix").and_then(Value::as_str) {
        cli::info(&format!("  {fix}"));
    }
    if finished.get("restored") == Some(&Value::Bool(true)) {
        let state = if finished.get("hadLogin") == Some(&Value::Bool(true)) {
            format!("\"{name}\" still holds the login it had.")
        } else {
            format!("\"{name}\" is signed out, as it was.")
        };
        cli::info(&format!("  Nothing was changed; {state}"));
    } else {
        cli::warn(&format!(
            "  The previous login could not be put back, so \"{name}\" is signed out rather than left on the wrong account. Run `zclaude account login {name}` to sign it in again."
        ));
    }
    Ok(exit::AUTH)
}

/// `zclaude account login <name>`.
pub fn login(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let record = client::profile(
        &client,
        parsed.arg(1).unwrap_or_default(),
        Some("be signed in to; it has no login"),
    )?;
    sign_in(&record, parsed, env, &client)
}

/// `zclaude account logout <name>`. Signed out on purpose: nothing is to be put back.
pub fn logout(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let name = parsed.arg(1).unwrap_or_default();
    let record = client::profile(&client, name, Some("be signed out; it has no login"))?;
    if client::text(&record, "provider") == "google" {
        let done = client.post(
            &format!("profiles/{name}/login"),
            &json!({ "step": "forget" }),
        )?;
        let from: Vec<&str> = done
            .get("removed")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if from.is_empty() {
            cli::info(&format!("\"{name}\" had no stored Gemini key."));
        } else {
            cli::success(&format!(
                "Removed the Gemini key for \"{name}\" from: {}.",
                from.join(", ")
            ));
        }
        cli::info(
            "The key still exists in your Google project. Delete it at https://aistudio.google.com/apikey if you no longer need it.",
        );
        return Ok(exit::OK);
    }
    if client::text(&record, "provider") == "zai" {
        let done = client.post(
            &format!("profiles/{name}/login"),
            &json!({ "forget": true }),
        )?;
        let from: Vec<&str> = done
            .get("removed")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if from.is_empty() {
            cli::info(&format!("\"{name}\" had no stored Z.ai key."));
        } else {
            cli::success(&format!(
                "Removed the Z.ai key for \"{name}\" from: {}.",
                from.join(", ")
            ));
        }
        cli::info(&format!(
            "The key still exists on your Z.ai account. Revoke it at {} if you no longer need it.",
            crate::accounts::zai::CONSOLE_KEYS_URL
        ));
        return Ok(exit::OK);
    }
    let bin = crate::accounts::claude_bin::require(env)?;
    let mut command =
        crate::accounts::claude_bin::profile_command(&bin, &client::text(&record, "dir"), &[]);
    command.args(["auth", "logout"]);
    let code = crate::accounts::claude_bin::run(&mut command)?;
    if code == 0 {
        let _ = client.delete(&format!("profiles/{name}/login"));
        cli::success(&format!(
            "\"{name}\" is signed out. Your other profiles and your default login are untouched."
        ));
    }
    Ok(code)
}
