//! `cdeck router log [--json] [-n N]`: the ledger's recent rows.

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
    let count = wanted.to_string();
    let query = [("n", count.as_str())];
    let reply = ask(home, env, "GET", "router/log", &query, &Value::Null)?;
    if parsed.flag("json") {
        cli::print_json(reply.get("entries").unwrap_or(&reply));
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
        "{}  {:<4} {:<4} {place:<18} {:<28} {:>6}ms  {tokens}{tries}",
        grey(&when),
        number("/status"),
        text("tier"),
        text("model"),
        number("/ms"),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_log_line_reads_as_nodes_does() {
        let entry = json!({"at": 0, "tier": "T3", "target": "alternates", "via": "glm.a", "model": "glm-x", "status": 200, "ms": 812, "attempts": 2, "usage": {"input": 10, "output": 3, "cacheRead": 7}});
        let line = log_line(&entry);
        assert!(line.contains("200  T3   alternates→glm.a"), "{line}");
        assert!(line.contains("   812ms  10in/3out +7c  2 tries"), "{line}");
        let bare = log_line(&json!({"at": 0, "tier": "T2", "status": 502, "ms": 5}));
        assert!(bare.contains("—"), "{bare}");
        assert!(bare.contains("T2"), "{bare}");
    }
}
