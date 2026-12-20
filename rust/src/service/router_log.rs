//! `zclaude router log [--summary] [--json] [-n N]`: the ledger's recent rows, or where the requests went added up.

use crate::model::cli::{self, Outcome, Parsed, Stream, Style, paint};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

use crate::service::router_cmd::ask;

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

pub(crate) fn run(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let wanted = parsed
        .value("number")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(50);
    let summary = parsed.flag("summary");
    let count = wanted.to_string();
    let query = [
        ("n", count.as_str()),
        ("summary", if summary { "1" } else { "0" }),
    ];
    let reply = ask(home, env, "GET", "router/log", &query, &Value::Null)?;
    if parsed.flag("json") {
        cli::print_json(reply.get("entries").unwrap_or(&reply));
        return Ok(cli::exit::OK);
    }
    if summary {
        for line in summary_lines(&reply) {
            cli::out(&line);
        }
        return Ok(cli::exit::OK);
    }
    let entries = reply
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        cli::info("Nothing routed yet.");
        return Ok(cli::exit::OK);
    }
    for entry in &entries {
        cli::out(&log_line(entry));
        if let Some(error) = entry.get("error").and_then(Value::as_str) {
            cli::warn(&format!("  {error}"));
        }
    }
    Ok(cli::exit::OK)
}

fn log_line(entry: &Value) -> String {
    let text = |k: &str| entry.get(k).and_then(Value::as_str).unwrap_or_default();
    let number = |p: &str| entry.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    let when = chrono::DateTime::from_timestamp_millis(i64::try_from(number("/at")).unwrap_or(0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();
    // Cache reads are most of an agentic turn's input tokens, so leaving them out makes a 24k-token turn read as two.
    let cached = if number("/usage/cacheRead") > 0 {
        format!(" +{}c", number("/usage/cacheRead"))
    } else {
        String::new()
    };
    let tokens = if entry.get("usage").is_some_and(|u| !u.is_null()) {
        format!(
            "{}in/{}out{cached}",
            number("/usage/input"),
            number("/usage/output")
        )
    } else {
        grey("—")
    };
    let target = if text("target").is_empty() {
        "—"
    } else {
        text("target")
    };
    let via = text("via");
    let place = if !via.is_empty() && via != text("target") {
        format!("{target}{}{via}", grey("→"))
    } else {
        target.to_owned()
    };
    // Shown only when it happened: "1 try" on every line would be noise.
    let tries = if number("/attempts") > 1 {
        grey(&format!("  {} tries", number("/attempts")))
    } else {
        String::new()
    };
    format!(
        "{}  {:<4} {:<7} {place:<18} {:<28} {:>6}ms  {tokens}{tries}",
        grey(&when),
        number("/status"),
        text("klass"),
        text("model"),
        number("/ms"),
    )
}

fn summary_lines(summary: &Value) -> Vec<String> {
    let requests = summary.get("requests").and_then(Value::as_u64).unwrap_or(0);
    if requests == 0 {
        return vec!["Nothing routed yet.".to_owned()];
    }
    let rows = summary
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let by: Vec<&str> = summary
        .get("answeredBy")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let failed = summary.get("failed").and_then(Value::as_u64).unwrap_or(0);
    let mut lines = vec![format!(
        "{requests} request{}, answered by {}{}:",
        if requests == 1 { "" } else { "s" },
        by.join(", "),
        if failed > 0 {
            format!("; {failed} failed")
        } else {
            String::new()
        }
    )];
    let width = rows
        .iter()
        .filter_map(|r| r.get("answeredBy").and_then(Value::as_str))
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(0)
        .max(8);
    for row in &rows {
        let n = |k: &str| row.get(k).and_then(Value::as_u64).unwrap_or(0);
        let cached = if n("cacheRead") > 0 {
            format!(" / {} cached", n("cacheRead"))
        } else {
            String::new()
        };
        let notes: Vec<String> = [
            (n("failed") > 0).then(|| format!("{} failed", n("failed"))),
            (n("moved") > 0).then(|| format!("{} moved on", n("moved"))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("  ({})", notes.join(", "))
        };
        lines.push(format!(
            "  {:<7} {:<width$}  {:<24} {:>5}×  {} in / {} out{cached}  {}s{notes}",
            row.get("klass").and_then(Value::as_str).unwrap_or_default(),
            row.get("answeredBy")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            row.get("model").and_then(Value::as_str).unwrap_or("-"),
            n("requests"),
            n("input"),
            n("output"),
            (n("ms") + 500) / 1000,
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_log_line_reads_as_nodes_does() {
        let entry = json!({"at": 0, "klass": "sonnet", "target": "alternates", "via": "glm.a", "model": "glm-x", "status": 200, "ms": 812, "attempts": 2, "usage": {"input": 10, "output": 3, "cacheRead": 7}});
        let line = log_line(&entry);
        assert!(line.contains("200  sonnet  alternates→glm.a"), "{line}");
        assert!(line.contains("   812ms  10in/3out +7c  2 tries"), "{line}");
        let bare = log_line(&json!({"at": 0, "klass": "opus", "status": 502, "ms": 5}));
        assert!(bare.contains("—"), "{bare}");
        assert!(bare.contains("opus"), "{bare}");
    }

    #[test]
    fn the_summary_prints_one_line_per_row() {
        let summary = json!({
            "requests": 3, "failed": 1, "answeredBy": ["glm.a"],
            "rows": [{"klass": "sonnet", "answeredBy": "glm.a", "model": "glm-x", "requests": 3, "failed": 1, "moved": 1, "input": 30, "output": 9, "cacheRead": 4, "ms": 2400}],
        });
        let lines = summary_lines(&summary);
        assert_eq!(lines[0], "3 requests, answered by glm.a; 1 failed:");
        assert_eq!(
            lines[1],
            "  sonnet  glm.a     glm-x                        3×  30 in / 9 out / 4 cached  2s  (1 failed, 1 moved on)"
        );
        assert_eq!(
            summary_lines(&json!({"requests": 0})),
            ["Nothing routed yet."]
        );
    }
}
