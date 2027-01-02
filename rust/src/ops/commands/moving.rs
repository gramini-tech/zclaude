//! `cdeck move <session>`: its work goes on in a new session, on another machine, harness or account.

use serde_json::{Value, json};

use super::{connect, session_at, text};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::ids::SessionId;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let usage = |why: &str| {
        CliError::usage(why)
            .with_hint("For example: cdeck move 4f1c --to lab, or cdeck move 4f1c --as work")
    };
    let (Some(word), None) = (parsed.arg(0), parsed.arg(1)) else {
        return Err(usage("`cdeck move` takes one session."));
    };
    let (on, profile, tier) = (parsed.value("on"), parsed.value("as"), parsed.value("tier"));
    let to = parsed.value("to");
    if to.or(on).or(profile).or(tier).is_none() {
        return Err(usage(
            "Say where to: --to a machine, --on a harness, --as an account.",
        ));
    }
    let (client, from) = session_at(connect(env)?, word)?;
    let id = SessionId::fresh();
    let shown = client.post(
        &format!("sessions/{from}/move"),
        &json!({ "id": id, "at": "terminal", "to": to, "harness": on, "profile": profile, "tier": tier }),
    )?;
    if parsed.flag("json") {
        cli::print_json(&shown);
        return Ok(exit::OK);
    }
    told(word, &id, &shown);
    Ok(exit::OK)
}

/// Say where the session called `word` goes on as `id`, and what is to be done next.
fn told(word: &str, id: &SessionId, shown: &Value) {
    let opened = shown.get("opened").unwrap_or(&Value::Null);
    let on = text(opened, "harness");
    let account = match text(opened, "profile") {
        "" => String::new(),
        name => format!(" as {name}"),
    };
    let machine = shown.pointer("/at/label").and_then(Value::as_str);
    let there = machine.map_or_else(String::new, |label| {
        format!(" on {label}, in {}", text(opened, "cwd"))
    });
    cli::success(&format!(
        "Moved to {on}{account}{there}. The new session is {id}."
    ));
    if let Some(note) = shown.get("note").and_then(Value::as_str) {
        cli::info(note);
    }
    let state = shown.pointer("/now/state").and_then(Value::as_str);
    let goes_on = matches!(state, Some("working" | "queued"));
    cli::info(&if goes_on {
        "It goes on with what was broken off; the old session is stopped and stays readable."
            .to_owned()
    } else {
        let machine = machine.or_else(|| Some(word.split_once('/')?.0));
        let machine = machine.map_or_else(String::new, |machine| format!("{machine}/"));
        format!("Say what is next: cdeck run --resume {machine}{id} \"…\"")
    });
}
