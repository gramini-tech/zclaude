//! `zclaude sessions`: what is running, on which account, and whether it is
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
        // Started outside zclaude: running, but its activity is not tracked.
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

pub fn sessions(parsed: &Parsed, env: &Env) -> Outcome {
    let overview = connect(env)?.get("sessions")?;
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
    if list.is_empty() {
        cli::info("Nothing is running.");
        cli::info("Sessions started by zclaude are tracked here; this machine only.");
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
            "A routed session's name is where it started; `zclaude router log` shows where each request went.",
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
    fn an_outside_session_names_its_pid_and_says_nothing_of_activity() {
        let session = json!({"profile": null, "state": "unknown", "tracked": false, "pid": 4242, "cwd": null});
        assert_eq!(
            line(&session, 7, 0.0, &view::UNICODE),
            "· unknown  outside                    pid 4242"
        );
    }
}
