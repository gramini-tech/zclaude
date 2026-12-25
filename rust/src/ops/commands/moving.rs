//! `cdeck move <session>`: its work goes on in a new session, on another harness or account.

use serde_json::{Value, json};

use super::{connect, session_at, text};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::ids::SessionId;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let usage = |why: &str| {
        CliError::usage(why).with_hint("For example: cdeck move 4f1c --on claude-code --as work")
    };
    let (Some(word), None) = (parsed.arg(0), parsed.arg(1)) else {
        return Err(usage("`cdeck move` takes one session."));
    };
    let (on, profile, tier) = (parsed.value("on"), parsed.value("as"), parsed.value("tier"));
    if on.or(profile).or(tier).is_none() {
        return Err(usage("Say where to: --on a harness, --as an account."));
    }
    let (client, from) = session_at(connect(env)?, word)?;
    let id = SessionId::fresh();
    let shown = client.post(
        &format!("sessions/{from}/move"),
        &json!({ "id": id, "at": "terminal", "harness": on, "profile": profile, "tier": tier }),
    )?;
    if parsed.flag("json") {
        cli::print_json(&shown);
        return Ok(exit::OK);
    }
    let opened = shown.get("opened").unwrap_or(&Value::Null);
    let on = text(opened, "harness");
    let account = match text(opened, "profile") {
        "" => String::new(),
        name => format!(" as {name}"),
    };
    cli::success(&format!("Moved to {on}{account}. The new session is {id}."));
    let state = shown.pointer("/now/state").and_then(Value::as_str);
    let goes_on = matches!(state, Some("working" | "queued"));
    cli::info(&if goes_on {
        "It goes on with what was broken off; the old session is stopped and stays readable."
            .to_owned()
    } else {
        let machine = word
            .split_once('/')
            .map(|(machine, _)| format!("{machine}/"));
        let machine = machine.unwrap_or_default();
        format!("Say what is next: cdeck run --resume {machine}{id} \"…\"")
    });
    Ok(exit::OK)
}
