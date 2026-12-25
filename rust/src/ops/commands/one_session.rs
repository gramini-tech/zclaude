//! `cdeck sessions stop|rm|export`: end, remove or write out sessions of the daemon's.

use std::io::{BufWriter, Write as _};

use serde_json::{Value, json};

use super::{connect, home, session_at, session_of, text};
use crate::harness::seen::Seen;
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::ids::{OrderId, SessionId};
use crate::session::log;
use crate::ui::wizard;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let usage = |why: &str| {
        CliError::usage(why)
            .with_hint("cdeck sessions [stop <id> | stop --all | rm <id> | export <id>]")
    };
    let word = parsed.arg(1);
    if parsed.arg(2).is_some() {
        return Err(usage("Name one session."));
    }
    match (parsed.arg(0).unwrap_or_default(), word) {
        ("stop", None) if parsed.flag("all") => stop_all(&connect(env)?),
        ("stop", Some(word)) => {
            let (client, id) = session_at(connect(env)?, word)?;
            end(&client, &id)?;
            cli::success(&format!("Session {id} has ended. Its history stays."));
            Ok(exit::OK)
        }
        ("rm", Some(word)) => {
            let (client, id) = session_at(connect(env)?, word)?;
            remove(parsed, &client, &id)
        }
        ("export", Some(word)) if word.contains('/') => Err(CliError::usage(
            "A session is exported on the machine that it works on.",
        )),
        ("export", Some(word)) => {
            let id = session_of(&connect(env)?, word)?;
            export(env, &id)
        }
        ("stop" | "rm" | "export", None) => Err(usage("Which session?")),
        (other, _) => Err(usage(&format!("`cdeck sessions` has no `{other}`."))),
    }
}

fn end(client: &Client, id: &SessionId) -> Result<(), CliError> {
    let order = json!({ "id": OrderId::fresh(), "at": "terminal", "do": "end" });
    client.post(&format!("sessions/{id}/orders"), &order)?;
    Ok(())
}

/// End those that have a process now. The children end with the session that started them.
fn stop_all(client: &Client) -> Outcome {
    let all = client.get("sessions")?;
    let teams = all.get("teams").and_then(Value::as_array);
    let live: Vec<&Value> = teams
        .into_iter()
        .flatten()
        .filter(|team| team.get("live") == Some(&Value::Bool(true)))
        .filter_map(|team| team.get("opened"))
        .filter(|opened| opened.get("parent").is_none_or(Value::is_null))
        .collect();
    let mut left = 0;
    for opened in &live {
        let id = text(opened, "id");
        match end(client, &id.into()) {
            Ok(()) => cli::success(&format!("Ended {id} in {}", text(opened, "cwd"))),
            Err(error) => {
                left += 1;
                cli::warn(&format!(
                    "{id} in {}: {}",
                    text(opened, "cwd"),
                    error.message
                ));
            }
        }
    }
    if live.is_empty() {
        cli::info("No session is running.");
    }
    Ok(if left == 0 { exit::OK } else { exit::INTERNAL })
}

fn remove(parsed: &Parsed, client: &Client, id: &SessionId) -> Outcome {
    let shown = client.get(&format!("sessions/{id}"))?;
    let title = shown.pointer("/now/title").and_then(Value::as_str);
    let title = title
        .filter(|t| !t.is_empty())
        .unwrap_or("nothing said yet");
    if !parsed.flag("yes") {
        if !cli::interactive() {
            return Err(CliError::usage(
                "Removing a session without a terminal needs --yes.",
            ));
        }
        let question = format!(
            "Remove \"{title}\" ({id})? Its history goes, with what rewinding needs. Files of the project stay as they are."
        );
        let choices = [("No, keep it", "keep"), ("Yes, remove it", "remove")];
        if wizard::choose(&question, &choices, "keep")? != "remove" {
            return Err(CliError::new(exit::INTERRUPTED, "Nothing was removed."));
        }
    }
    let gone = client.delete(&format!("sessions/{id}"))?;
    let children = gone
        .get("removed")
        .and_then(Value::as_array)
        .map_or(0, |all| all.len() - 1);
    let with = match children {
        0 => String::new(),
        1 => " and the session it started".to_owned(),
        n => format!(" and the {n} sessions it started"),
    };
    cli::success(&format!("Removed \"{title}\"{with}."));
    Ok(exit::OK)
}

/// Every event as a line of JSON, with nothing in it that points to another program's record.
fn export(env: &Env, id: &SessionId) -> Outcome {
    let home = home(env)?;
    let wrong = |error: log::LogError| CliError::internal(error.to_string());
    let events = log::read(&home, id, 0).map_err(wrong)?;
    let (opened, _) = log::ends(&log::dir_of(&home, id).map_err(wrong)?, 0).map_err(wrong)?;
    let mut seen = Seen::of(opened, home, env.clone());
    let mut out = BufWriter::new(std::io::stdout().lock());
    for event in events {
        let line = serde_json::to_string(&seen.event(event))
            .map_err(|error| CliError::internal(error.to_string()))?;
        // Whoever reads may have enough before the end.
        if writeln!(out, "{line}").is_err() {
            break;
        }
    }
    let _ = out.flush();
    Ok(exit::OK)
}
