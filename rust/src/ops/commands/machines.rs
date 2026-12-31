//! `cdeck machines`: every machine of the deck, whether it is reached, what room it has and what
//! waits there; and `cdeck machines remove`, which takes one out.

use std::io::IsTerminal as _;

use serde_json::Value;

use self::laid::{Wide, laid};
use self::room::room;
use super::{connect, fleet_out, text};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::view;
use crate::ops::when::elapsed;
use crate::ui::terminal;

mod laid;
mod room;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match (parsed.arg(0), parsed.arg(1), parsed.arg(2)) {
        (None, ..) => list(parsed, env),
        (Some("remove"), Some(name), None) => fleet_out::remove(parsed, env, name),
        _ => Err(CliError::usage("That is not a way to use it.")
            .with_hint("cdeck machines [remove <name>]")),
    }
}

fn counted(count: usize, one: &str, many: &str) -> Option<String> {
    (count > 0).then(|| format!("{count} {}", if count == 1 { one } else { many }))
}

/// Since when a machine is away, and why where that is known.
fn away(machine: &Value, now: f64) -> String {
    let seen = machine.get("seen_ms").and_then(Value::as_f64);
    let seen = seen.map_or_else(
        || "not reached yet".to_owned(),
        |at| format!("last seen {}", elapsed(at, now)),
    );
    let why = text(machine, "why");
    if why.is_empty() {
        seen
    } else {
        format!("{seen} ({why})")
    }
}

/// One machine, in as many lines as it takes. `api` is what this one speaks.
fn line(machine: &Value, api: u64, wide: Wide, now: f64, marks: &view::Marks) -> String {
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
        vec![away(machine, now)]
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
    laid(text(machine, "label"), is_up, &says, wide, marks)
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
    let labels = all.iter().map(|m| text(m, "label").chars().count());
    let wide = Wide {
        label: labels.max().unwrap_or(0),
        // What a script reads stays one line for each machine.
        line: terminal::columns()
            .filter(|_| std::io::stdout().is_terminal())
            .unwrap_or(usize::MAX),
    };
    let (now, marks) = (crate::model::time::now_js(), view::Marks::for_stdout());
    for machine in all {
        cli::out(&line(machine, api, wide, now, &marks));
    }
    if all.len() < 2 {
        cli::info(
            "Another machine joins with `cdeck fleet add <ssh host>` here, or `cdeck fleet <name>` there.",
        );
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
                   "memory": {"total": 64_u64 << 30, "free": 12_u64 << 30},
                   "gpus": [{"name": "A6000", "shares": false, "memory": {"total": 48_u64 << 30, "free": 9_u64 << 30}},
                            {"name": "Built in", "shares": true}]}});
        let at = |one: &Value, api, line| {
            let wide = Wide { label: 6, line };
            super::line(one, api, wide, 1_000.0 + 7_200_000.0, &view::UNICODE)
        };
        assert_eq!(
            at(&one, 1, 50),
            "● lab     load 3.1 on 18 cores,\n          memory 12 of 64 GB free,\n          A6000 with 9 of 48 GB free, Built in,\n          1 team, 2 questions wait"
        );
        let said = |one: &Value, api| at(one, api, usize::MAX);
        assert_eq!(
            said(&one, 1),
            "● lab     load 3.1 on 18 cores, memory 12 of 64 GB free, A6000 with 9 of 48 GB free, Built in, 1 team, 2 questions wait"
        );
        one["is"]["room"] = json!(1);
        assert!(said(&one, 1).contains("Built in, room for 1 more team, 1 team, 2"));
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
