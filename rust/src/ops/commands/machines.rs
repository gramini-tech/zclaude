//! `cdeck machines`: every machine of the deck, whether it is reached, what room it has and what
//! waits there; and `cdeck machines remove`, which takes one out.

use serde_json::{Value, json};

use super::{connect, text};
use crate::model::cli::{self, CliError, Outcome, Parsed, Style, exit};
use crate::model::env::Env;
use crate::model::view::{self, style};
use crate::ops::when::elapsed;
use crate::ui::wizard;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match (parsed.arg(0), parsed.arg(1), parsed.arg(2)) {
        (None, ..) => list(parsed, env),
        (Some("remove"), Some(name), None) => remove(parsed, env, name),
        _ => Err(CliError::usage("That is not a way to use it.")
            .with_hint("cdeck machines [remove <name>]")),
    }
}

const GIGABYTE: u64 = 1 << 30;

/// What a machine has room for. What it cannot tell is left out.
fn room(is: &Value) -> Vec<String> {
    let number = |at: &str| is.pointer(at).and_then(Value::as_u64);
    let load = is.get("load").and_then(Value::as_f64);
    let mut says = Vec::new();
    match (load, number("/cores")) {
        (Some(load), Some(cores)) => says.push(format!("load {load:.1} on {cores} cores")),
        (None, Some(cores)) => says.push(format!("{cores} cores")),
        _ => {}
    }
    if let (Some(free), Some(total)) = (number("/memory/free"), number("/memory/total")) {
        says.push(format!(
            "{} of {} GB free",
            free / GIGABYTE,
            total / GIGABYTE
        ));
    }
    if let Some(room) = number("/room") {
        says.push(match room {
            0 => "room for no more teams".to_owned(),
            1 => "room for 1 more team".to_owned(),
            n => format!("room for {n} more teams"),
        });
    }
    says
}

fn counted(count: usize, one: &str, many: &str) -> Option<String> {
    (count > 0).then(|| format!("{count} {}", if count == 1 { one } else { many }))
}

/// One machine as a line. `api` is what this one speaks.
fn line(machine: &Value, api: u64, width: usize, now: f64, marks: &view::Marks) -> String {
    let is_up = machine.get("up") == Some(&Value::Bool(true));
    let is = machine.get("is").unwrap_or(&Value::Null);
    let teams = is.get("teams").and_then(Value::as_array);
    let teams = teams.map_or(&[][..], Vec::as_slice);
    let at = |team: &Value, at: &str| team.pointer(at).cloned().unwrap_or_default();
    let open = teams
        .iter()
        .filter(|t| at(t, "/now/state") != "closed" && at(t, "/opened/parent").is_null());
    let asks = teams
        .iter()
        .filter_map(|t| t.pointer("/now/asks")?.as_array())
        .map(Vec::len)
        .sum();
    let mut says = if is_up {
        room(is)
    } else {
        let seen = machine.get("seen_ms").and_then(Value::as_f64);
        let seen = seen.map_or_else(
            || "not reached yet".to_owned(),
            |at| format!("last seen {}", elapsed(at, now)),
        );
        let why = text(machine, "why");
        vec![if why.is_empty() {
            seen
        } else {
            format!("{seen} ({why})")
        }]
    };
    says.extend(counted(open.count(), "team", "teams"));
    says.extend(counted(asks, "question waits", "questions wait"));
    if is
        .get("api")
        .and_then(Value::as_u64)
        .is_some_and(|a| a < api)
    {
        says.push(format!("needs an update (it runs {})", text(is, "version")));
    }
    if machine.get("me") == Some(&Value::Bool(true)) {
        says.push("this machine".to_owned());
    }
    let dot = if is_up {
        style(&marks.dots.0.to_string(), Style::Green)
    } else {
        style(&marks.dots.1.to_string(), Style::Grey)
    };
    let label = text(machine, "label");
    format!(
        "{dot} {label:<width$}  {}",
        style(&says.join(", "), Style::Grey)
    )
}

fn list(parsed: &Parsed, env: &Env) -> Outcome {
    let deck = connect(env)?.get("machines")?;
    if parsed.flag("json") {
        cli::print_json(&deck);
        return Ok(exit::OK);
    }
    let all = deck.get("machines").and_then(Value::as_array);
    let all = all.map_or(&[][..], Vec::as_slice);
    let api = deck.get("api").and_then(Value::as_u64).unwrap_or(0);
    let width = all.iter().map(|m| text(m, "label").chars().count());
    let width = width.max().unwrap_or(0);
    let (now, marks) = (crate::model::time::now_js(), view::Marks::for_stdout());
    for machine in all {
        cli::out(&line(machine, api, width, now, &marks));
    }
    if all.len() < 2 {
        cli::info("Another machine joins with `cdeck sync on` here and there.");
    }
    Ok(exit::OK)
}

fn remove(parsed: &Parsed, env: &Env, name: &str) -> Outcome {
    let client = connect(env)?;
    if !parsed.flag("yes") {
        if !cli::interactive() {
            return Err(CliError::usage(
                "Removing a machine without a terminal needs --yes.",
            ));
        }
        let question = format!(
            "Remove {name} from the deck? No other machine talks to it from then on, and it stops syncing. Its teams and files stay on it."
        );
        let choices = [("No, keep it", "keep"), ("Yes, remove it", "remove")];
        if wizard::choose(&question, &choices, "keep")? != "remove" {
            return Err(CliError::new(exit::INTERRUPTED, "Nothing was removed."));
        }
    }
    let done = client.post("sync/remove", &json!({ "name": name }))?;
    cli::success(&format!("Removed {}.", text(&done, "removed")));
    // The link is cut; what the machine already holds is beyond this one's reach.
    cli::info(
        "Was it lost or stolen? It still holds a Google sign-in and a copy of the vault's key. \
         End cdeck's access at myaccount.google.com/connections, then make a new vault: `cdeck sync \
         on` on each machine that you keep, after `cdeck sync off --erase` on one.",
    );
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_says_its_room_or_since_when_it_is_away_and_what_waits_there() {
        let teams = json!([
            {"opened": {"id": "a"}, "now": {"state": "waiting", "asks": [{}, {}]}},
            {"opened": {"id": "b", "parent": "a"}, "now": {"state": "working"}},
            {"opened": {"id": "c"}, "now": {"state": "closed", "asks": []}},
        ]);
        let mut one = json!({"id": "m1", "label": "lab", "me": false, "up": true, "seen_ms": 1_000,
            "is": {"api": 1, "version": "0.8.0", "cores": 18, "load": 3.06, "teams": teams,
                   "memory": {"total": 64_u64 << 30, "free": 12_u64 << 30}}});
        let said = |one: &Value, api| line(one, api, 6, 1_000.0 + 7_200_000.0, &view::UNICODE);
        assert_eq!(
            said(&one, 1),
            "● lab     load 3.1 on 18 cores, 12 of 64 GB free, 1 team, 2 questions wait"
        );
        one["is"]["room"] = json!(1);
        assert!(said(&one, 1).contains("GB free, room for 1 more team, 1 team, 2"));
        assert!(said(&one, 2).ends_with("needs an update (it runs 0.8.0)"));
        one["up"] = json!(false);
        one["why"] = json!("no answer");
        assert_eq!(
            said(&one, 1),
            "○ lab     last seen 2h ago (no answer), 1 team, 2 questions wait"
        );
        let never = json!({"label": "new", "up": false, "seen_ms": null, "is": null});
        assert_eq!(said(&never, 1), "○ new     not reached yet");
    }
}
