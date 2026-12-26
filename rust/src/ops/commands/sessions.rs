//! `cdeck sessions`: what is running, on which account, and whether it is
//! doing anything (Node's session-commands.js).
//!
//! Two terminals on one account share its five-hour window, so before starting
//! a third it is worth knowing that two are already there and one has been
//! asleep since lunch.

use crate::model::cli::{self, Outcome, Parsed, Style, exit};
use crate::model::env::Env;
use serde_json::Value;

use super::connect;
use crate::model::view::{self, style};
use crate::ops::when::elapsed;

fn state_text(state: &str) -> &str {
    match state {
        "working" => "active",
        // Started outside cdeck: running, but its activity is not tracked.
        "unknown" => "outside",
        other => other,
    }
}

fn pad(text: &str, width: usize) -> String {
    format!("{text:<width$}")
}

/// One session as a line: a dot for its state, the profile, the state, how long
/// quiet, whether it is routed, and where it runs.
fn line(session: &Value, width: usize, now: f64, marks: &view::Marks) -> String {
    let field = |name: &str| session.get(name).and_then(Value::as_str);
    let state = field("state").unwrap_or_default();
    let grey = |text: &str| style(text, Style::Grey);
    let dot = match state {
        "working" => style(&marks.dots.0.to_string(), Style::Green),
        "idle" => grey(&marks.dots.1.to_string()),
        _ => grey(&marks.dots.2.to_string()),
    };
    let last = if session.get("tracked") == Some(&Value::Bool(true)) {
        let active = session
            .get("lastActiveAt")
            .and_then(Value::as_f64)
            .filter(|a| *a > 0.0);
        let at = active
            .or_else(|| session.get("startedAt").and_then(Value::as_f64))
            .unwrap_or(0.0);
        pad(&elapsed(at, now), 9)
    } else {
        " ".repeat(9)
    };
    // A routed session is not spending the account its profile names, so the
    // profile column alone would mislead anybody reading this to decide where to start the next one.
    let via = if session.get("routed") == Some(&Value::Bool(true)) {
        "routed  "
    } else {
        "        "
    };
    let place = field("cwd").map_or_else(
        || {
            format!(
                "pid {}",
                session.get("pid").and_then(Value::as_u64).unwrap_or(0)
            )
        },
        str::to_owned,
    );
    format!(
        "{dot} {}  {} {} {}{}",
        pad(field("profile").unwrap_or("unknown"), width),
        pad(state_text(state), 8),
        grey(&last),
        grey(via),
        grey(&place)
    )
}

/// How many of the deck's sessions are listed; `cdeck machines --json` has them all.
const TEAMS: usize = 12;

/// What the commands take for a session: the start of its id, after its machine when that is
/// another one.
fn name_of(team: &Value) -> String {
    let field = |at: &str| team.pointer(at).and_then(Value::as_str);
    let id: String = field("/opened/id")
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    field("/at/label").map_or(id.clone(), |label| format!("{label}/{id}"))
}

/// A session of a daemon's as a line: its name, what it does, and what it is about.
fn team(team: &Value, width: usize, now: f64, marks: &view::Marks) -> String {
    let field = |at: &str| team.pointer(at).and_then(Value::as_str).unwrap_or_default();
    let grey = |text: &str| style(text, Style::Grey);
    let state = field("/now/state");
    let is_away = team.pointer("/at/up") == Some(&Value::Bool(false));
    let dot = match state {
        // What it was doing when its machine was last reached.
        _ if is_away => grey(&marks.dots.2.to_string()),
        "working" => style(&marks.dots.0.to_string(), Style::Green),
        "waiting" => style("?", Style::Yellow),
        "failed" => style("!", Style::Red),
        _ => grey(&marks.dots.1.to_string()),
    };
    let at = team.pointer("/now/at_ms").and_then(Value::as_f64);
    let title = match field("/now/title") {
        "" => "nothing said yet",
        title => title,
    };
    // The one that answered it last; before that, the one it was started on.
    let account = [field("/account"), field("/opened/profile")];
    let account = account.into_iter().find(|name| !name.is_empty());
    let account = account.map_or_else(String::new, |name| format!(" as {name}"));
    let away = if is_away { ", not reached now" } else { "" };
    let place = format!(
        "{}{account} in {}{away}",
        field("/opened/harness"),
        field("/opened/cwd")
    );
    format!(
        "{dot} {}  {} {} {title} {}",
        pad(&name_of(team), width),
        pad(state, 8),
        grey(&pad(&elapsed(at.unwrap_or(0.0), now), 9)),
        grey(&place)
    )
}

/// The sessions of every machine that are not over, the one active last first. Whether there was
/// any.
fn teams(deck: &Value) -> bool {
    let machines = deck.get("machines").and_then(Value::as_array);
    let mut open: Vec<&Value> = machines
        .into_iter()
        .flatten()
        .filter_map(|machine| machine.pointer("/is/teams")?.as_array())
        .flatten()
        .filter(|t| t.pointer("/now/state").and_then(Value::as_str) != Some("closed"))
        .collect();
    open.sort_by_key(|t| std::cmp::Reverse(t.pointer("/now/at_ms").and_then(Value::as_i64)));
    let shown = open.iter().take(TEAMS);
    let width = shown.map(|t| name_of(t).chars().count()).max().unwrap_or(0);
    let (now, marks) = (crate::model::time::now_js(), view::Marks::for_stdout());
    for one in open.iter().take(TEAMS) {
        cli::out(&team(one, width, now, &marks));
    }
    if open.len() > TEAMS {
        cli::info(&format!(
            "{} older ones: cdeck machines --json",
            open.len() - TEAMS
        ));
    }
    !open.is_empty()
}

pub fn sessions(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let overview = client.get("sessions")?;
    if parsed.flag("json") {
        cli::print_json(&overview);
        return Ok(exit::OK);
    }
    let list: Vec<&Value> = overview
        .get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let has_teams = teams(&client.get("machines")?);
    if list.is_empty() {
        if has_teams {
            return Ok(exit::OK);
        }
        cli::info("Nothing is running.");
        cli::info("Sessions started by cdeck are tracked here, on every machine of the deck.");
        return Ok(exit::OK);
    }
    let width = list
        .iter()
        .map(|s| {
            s.get("profile")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .chars()
                .count()
        })
        .max()
        .unwrap_or(0)
        .max(7);
    let now = crate::model::time::now_js();
    let marks = view::Marks::for_stdout();
    cli::out(
        &list
            .iter()
            .map(|s| line(s, width, now, &marks))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let crowded = overview
        .get("byProfile")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pair| {
            let (name, counts) = (pair.get(0)?.as_str()?, pair.get(1)?);
            let total = counts.get("total")?.as_u64()?;
            (total > 1).then(|| format!("{name} runs {total} sessions on one account's limits"))
        });
    let notes: Vec<String> = crowded.collect();
    let routed = list
        .iter()
        .any(|s| s.get("routed") == Some(&Value::Bool(true)));
    view::print(
        None,
        &[],
        &notes,
        routed.then_some(
            "A routed session's name is where it started; `cdeck router log` shows where each request went.",
        ),
    );
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_tracked_session_line_has_its_quiet_time_and_place() {
        let session = json!({"profile": "work", "state": "idle", "tracked": true, "lastActiveAt": 0, "startedAt": 1_000,
            "routed": true, "cwd": "/w/x", "pid": 7});
        assert_eq!(
            line(&session, 7, 1_000.0 + 3.0 * 3_600_000.0, &view::UNICODE),
            "○ work     idle     3h ago    routed  /w/x"
        );
    }

    #[test]
    fn a_session_of_the_daemon_is_listed_by_the_start_of_its_id_and_its_first_words() {
        let one = json!({
            "opened": {"id": "0123456789ab", "harness": "native", "profile": "work", "cwd": "/w"},
            "now": {"state": "waiting", "title": "Fix it", "at_ms": 1_000},
        });
        let now = 1_000.0 + 3.0 * 3_600_000.0;
        assert_eq!(
            team(&one, 8, now, &view::UNICODE),
            "? 01234567  waiting  3h ago    Fix it native as work in /w"
        );
        let deck = |state: &str| json!({"machines": [{"is": null}, {"is": {"teams": [{"now": {"state": state}}]}}]});
        assert!(!teams(&deck("closed")) && teams(&deck("idle")));

        // On another machine it is named with it, and says when that cannot be reached.
        let mut there = one.clone();
        there["at"] = json!({"id": "m2", "label": "lab", "up": false});
        assert_eq!(
            team(&there, 12, now, &view::UNICODE),
            "· lab/01234567  waiting  3h ago    Fix it native as work in /w, not reached now"
        );

        // A child works on the account of its role, wherever its parent was started.
        let mut placed = one;
        placed["account"] = json!("side");
        assert!(team(&placed, 8, now, &view::UNICODE).ends_with("native as side in /w"));
    }

    #[test]
    fn an_outside_session_names_its_pid_and_says_nothing_of_activity() {
        let session = json!({"profile": null, "state": "unknown", "tracked": false, "pid": 4242, "cwd": null});
        assert_eq!(
            line(&session, 7, 0.0, &view::UNICODE),
            "· unknown  outside                    pid 4242"
        );
    }
}
