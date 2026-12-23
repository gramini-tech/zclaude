//! `zclaude usage`: one table, a row per account, each window a coloured gauge
//! with its number and when it resets; the account new sessions start on is
//! ticked (Node's `account list --usage`, profiles/commands/list.js).
//!
//! A profile on the same account as an earlier row says so instead of
//! repeating its numbers. Model servers are listed under it, and what needs
//! doing (an expired login, a profile on the wrong account) comes last, each
//! with its command.

use std::collections::BTreeMap;

use crate::model::cli::{self, Outcome, Parsed, Style, exit};
use crate::model::env::Env;
use serde_json::Value;

use super::{connect, text};
use crate::model::view::{self, severity, style};
use crate::ops::table::{self, Counts, Options, Reading, Row};
use crate::ops::text::sign_in_hint;

/// The account list rows with their reading merged in (`account list --usage --json`).
fn with_readings(rows: &[Value], readings: &Value) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                let mut merged = row.clone();
                let usage = readings
                    .get(text(row, "name"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if let Some(fields) = merged.as_object_mut() {
                    fields.insert("usage".into(), usage);
                }
                merged
            })
            .collect(),
    )
}

fn counts_of(by_profile: &Value, name: &str) -> Option<Counts> {
    by_profile.as_array()?.iter().find_map(|pair| {
        if pair.get(0)?.as_str()? != name {
            return None;
        }
        let counts = pair.get(1)?;
        let n = |f: &str| counts.get(f).and_then(Value::as_u64).unwrap_or(0);
        Some(Counts {
            working: n("working"),
            idle: n("idle"),
            unknown: n("unknown"),
            total: n("total"),
        })
    })
}

fn names_in(row: &Value, field: &str) -> Vec<String> {
    row.get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

pub fn usage(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let rows_reply = client.get("profiles")?;
    let rows: Vec<Value> = rows_reply.as_array().cloned().unwrap_or_default();
    let readings = client.get(if parsed.flag("force") {
        "usage?force=1"
    } else {
        "usage"
    })?;
    if parsed.flag("json") {
        cli::print_json(&with_readings(&rows, &readings));
        return Ok(exit::OK);
    }
    let active = text(&client.get("use")?, "active").to_owned();
    let sessions = client.get("sessions").unwrap_or(Value::Null);
    print_table(
        &rows,
        &readings,
        &active,
        sessions.get("byProfile").unwrap_or(&Value::Null),
    );
    Ok(exit::OK)
}

/// Two names for one account would repeat the same numbers. The account new
/// sessions start on keeps them; otherwise the first name does, and every
/// other name says whose they are.
fn owner_of(row: &Value, plans: &[&Value], active: &str) -> String {
    let name = text(row, "name");
    let mut group = names_in(row, "sameAccountAs");
    group.push(name.to_owned());
    if group.iter().any(|n| n == active) {
        return active.to_owned();
    }
    plans
        .iter()
        .map(|p| text(p, "name"))
        .find(|n| group.iter().any(|g| g == n))
        .unwrap_or(name)
        .to_owned()
}

/// What needs doing, each with its command: a login to renew, a profile on the wrong account.
fn notes_for(
    rows: &[Value],
    plans: &[&Value],
    readings: &Value,
    marks: &view::Marks,
) -> Vec<String> {
    let mut notes = Vec::new();
    for row in plans {
        let name = text(row, "name");
        if let Some(need) = row.get("signIn").filter(|n| !n.is_null()) {
            notes.push(sign_in_note(name, need, marks.arrow));
            continue;
        }
        let state = readings.get(name).map_or("", |u| text(u, "state"));
        if let Some(hint) = sign_in_hint(state, name, name == "claude") {
            notes.push(format!(
                "{name}: {}   {} {}",
                hint.why, marks.arrow, hint.how
            ));
        }
    }
    let previous = rows
        .iter()
        .find(|r| text(r, "name") == "claude")
        .map(|r| text(r, "previous"))
        .filter(|p| !p.is_empty());
    if let Some(previous) = previous {
        notes.push(format!(
            "your default login was signed in outside zclaude; it was {previous}"
        ));
    }
    notes
}

/// What a login only the person can repair needs, from the row's `signIn`: what is wrong, the
/// account to sign in as, and the command.
fn sign_in_note(name: &str, need: &Value, arrow: &str) -> String {
    let why = match text(need, "why") {
        "signedOut" => "signed out",
        "wrongAccount" => "signed in to another account",
        _ => "login expired",
    };
    let who = match text(need, "as") {
        "" => String::new(),
        account => format!(", sign in as {account}"),
    };
    let how = if name == "claude" {
        "/login in Claude Code".to_owned()
    } else {
        format!("run `zclaude account login {name}`")
    };
    format!("{name}: {why}{who}   {arrow} {how}")
}

/// Everything the table is drawn from.
struct Inputs<'a> {
    rows: &'a [Value],
    readings: &'a Value,
    active: &'a str,
    by_profile: &'a Value,
    columns: usize,
    now: f64,
    /// The marks to draw with: Unicode on a terminal that takes colour, ASCII otherwise.
    marks: view::Marks,
}

/// The table, the notes and the hint as printed.
fn render_table(inputs: &Inputs<'_>) -> String {
    let Inputs {
        rows,
        readings,
        active,
        by_profile,
        columns,
        now,
        marks,
    } = *inputs;
    let (helpers, plans): (Vec<&Value>, Vec<&Value>) = rows
        .iter()
        .partition(|r| r.get("primary") == Some(&Value::Bool(false)));
    let parsed: BTreeMap<String, Reading> = readings
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, entry)| Some((name.clone(), Reading::parse(entry)?)))
        .collect();
    let table_rows: Vec<Row<'_>> = plans
        .iter()
        .map(|r| Row {
            name: text(r, "name"),
            reading: parsed.get(text(r, "name")),
            busy: counts_of(by_profile, text(r, "name")),
            loading: false,
        })
        .collect();
    let paint = |gauge: &str, pct: f64| style(gauge, severity(pct));
    let laid = table::layout(
        &table_rows,
        &Options {
            columns,
            now,
            heading: "account",
            colour: &paint,
            marks,
        },
    );
    let blank = " ".repeat(marks.tick.chars().count());
    // The name column, two spaces, then what the row has to say, cut so the line stays inside
    // the terminal (two for the cursor, one so a full line never touches the edge).
    let said = |mark: &str, name: &str, text: &str| {
        let room = columns.saturating_sub(3 + laid.width + 2);
        let said = style(&table::cut(text, room, &marks), Style::Grey);
        format!("{mark}{}  {said}", table::fit(name, laid.width, &marks))
    };
    let lines = plans.iter().zip(&laid.rows).map(|(row, laid_row)| {
        let name = text(row, "name");
        let mark = if name == active {
            style(marks.tick, Style::Green)
        } else {
            blank.clone()
        };
        let owner = owner_of(row, &plans, active);
        if owner == name {
            format!("{mark}{laid_row}")
        } else {
            said(&mark, name, &format!("same account as {owner}"))
        }
    });
    let helper_lines = helpers.iter().map(|row| {
        said(
            &blank,
            text(row, "name"),
            "your own model server: a helper, no limits",
        )
    });
    let body: Vec<String> = lines.chain(helper_lines).collect();
    let hint = "Switch: `zclaude use <account>` · accounts: `zclaude account list` · refresh: `zclaude usage --force`";
    let notes: Vec<String> = notes_for(rows, &plans, readings, &marks)
        .into_iter()
        .map(|note| table::cut(&note, columns.saturating_sub(4), &marks))
        .collect();
    let footer = view::render_with(
        &marks,
        None,
        &[],
        &notes,
        Some(&table::cut(hint, columns, &marks)),
    );
    format!(
        "  {}\n{}\n{footer}",
        style(&laid.header, Style::Grey),
        body.join("\n")
    )
}

fn print_table(rows: &[Value], readings: &Value, active: &str, by_profile: &Value) {
    let inputs = Inputs {
        rows,
        readings,
        active,
        by_profile,
        columns: view::columns(&Env::process()),
        now: crate::model::time::now_js(),
        marks: view::Marks::for_stdout(),
    };
    cli::out(&render_table(&inputs));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_table_is_what_nodes_usage_prints_for_the_same_home() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/ops/usage.rows.json"
        )))
        .unwrap();
        let readings: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/ops/usage.readings.json"
        )))
        .unwrap();
        let now: f64 = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/ops/usage.now"
        ))
        .trim()
        .parse()
        .unwrap();
        let inputs = Inputs {
            rows: &rows,
            readings: &readings,
            active: "work",
            by_profile: &Value::Null,
            columns: 120,
            now,
            marks: view::UNICODE,
        };
        let drawn = render_table(&inputs);
        assert_eq!(
            format!("{drawn}\n"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/usage.table.txt"
            ))
        );
    }

    #[test]
    fn json_is_the_account_list_with_each_reading_appended() {
        let rows = vec![
            json!({"name": "claude", "provider": "anthropic"}),
            json!({"name": "ml", "primary": false}),
        ];
        let readings = json!({"claude": {"state": "ok"}});
        let merged = with_readings(&rows, &readings);
        assert_eq!(merged.pointer("/0/usage/state"), Some(&json!("ok")));
        assert_eq!(merged.pointer("/1/usage"), Some(&Value::Null));
        let keys: Vec<&str> = merged
            .pointer("/0")
            .and_then(Value::as_object)
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["name", "provider", "usage"]);
    }

    #[test]
    fn busy_counts_are_read_from_the_by_profile_pairs() {
        let by =
            json!([["work", {"working": 1, "idle": 1, "unknown": 0, "total": 2, "newest": 5}]]);
        assert_eq!(
            counts_of(&by, "work"),
            Some(Counts {
                working: 1,
                idle: 1,
                unknown: 0,
                total: 2
            })
        );
        assert_eq!(counts_of(&by, "home"), None);
    }

    #[test]
    fn same_account_and_helper_rows_are_cut_to_the_terminal() {
        let rows = vec![
            json!({"name": "claude", "provider": "anthropic", "sameAccountAs": ["averyveryverylongprofilename42"]}),
            json!({"name": "averyveryverylongprofilename42", "provider": "anthropic", "sameAccountAs": ["claude"]}),
            json!({"name": "ml", "primary": false}),
        ];
        let readings = json!({"claude": {"state": "ok", "fiveHour": {"pct": 10, "resetsAt": null}, "weekly": {"pct": 4, "resetsAt": null}, "scoped": []}});
        for columns in [40usize, 60, 80] {
            let inputs = Inputs {
                rows: &rows,
                readings: &readings,
                active: "claude",
                by_profile: &Value::Null,
                columns,
                now: 0.0,
                marks: view::UNICODE,
            };
            let drawn = render_table(&inputs);
            for l in drawn.lines() {
                assert!(
                    l.chars().count() <= columns,
                    "columns={columns}: {l:?} is {} wide",
                    l.chars().count()
                );
            }
        }
    }
}
