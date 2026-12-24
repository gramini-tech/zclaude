//! What an agent is, as a row of `assets/agents.json`: how to start it, how to sign a login in,
//! which variable keeps one login apart from another, and how to read what a login has left.
//! Adding an agent is adding a row.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use crate::providers::{Window, WindowSource, WindowStatus};

/// The rows that come with the program.
const ROWS: &str = include_str!("../../../assets/agents.json");
/// The limit on the command that prints what a login has left.
const USAGE_LIMIT: Duration = Duration::from_secs(30);

/// Where the variable that isolates a login keeps the agent's things.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isolate {
    pub variable: String,
    /// The folder the agent uses by default, under the home, which the variable replaces.
    #[serde(default)]
    pub under: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    /// Its name in settings and on the command line.
    pub id: String,
    /// As a person reads it.
    pub name: String,
    pub program: String,
    /// What makes the program serve ACP on its stdio.
    pub args: Vec<String>,
    /// The command that signs a login in; empty where the agent has none.
    #[serde(default)]
    pub sign_in: Vec<String>,
    /// `None`: a login of ours cannot be kept apart, so it runs on the person's own.
    #[serde(default)]
    pub isolation: Option<Isolate>,
    /// Arguments that print a login's usage as JSON; empty where there is none.
    #[serde(default)]
    pub usage: Vec<String>,
    #[serde(default)]
    pub images: bool,
    /// Built and documented, and not run here yet: not offered.
    #[serde(default)]
    pub off: bool,
    pub install: String,
    /// Where each command was read, and when.
    pub source: String,
}

#[derive(Debug, Deserialize)]
struct File {
    agents: Vec<Row>,
}

/// The rows of a table.
///
/// # Errors
///
/// The text is not a table of rows: what is wrong with it, in words.
pub fn parse(text: &str) -> Result<Vec<Row>, String> {
    let file: File = serde_json::from_str(text).map_err(|e| format!("agents.json: {e}"))?;
    for (at, row) in file.agents.iter().enumerate() {
        let wrong = |what: &str| Err(format!("agents.json, row {:?}: {what}", row.id));
        if row.id.is_empty() || row.program.is_empty() || row.source.is_empty() {
            return wrong("it needs an id, a program and a source");
        }
        if file.agents.iter().take(at).any(|other| other.id == row.id) {
            return wrong("its id is used twice");
        }
    }
    Ok(file.agents)
}

/// The rows of this program. A table that does not parse offers no agent; a test holds it.
#[must_use]
pub fn built_in() -> Vec<Row> {
    parse(ROWS).unwrap_or_else(|error| {
        tracing::error!(%error, "no agent can be offered");
        Vec::new()
    })
}

/// One signed-in login of an agent on one machine.
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessLogin {
    /// The row it is a login of.
    pub agent: String,
    /// The profile that holds it.
    pub profile: String,
    /// The machine whose environment holds the login (a task for it runs there).
    pub machine: String,
    /// The login's own root (its isolated environment), on that machine.
    pub root: PathBuf,
    pub account_label: Option<String>,
    pub plan: Option<String>,
    pub windows: Vec<Window>,
}

impl HarnessLogin {
    /// Whether its windows leave room for a task, as the agent's own usage command says
    /// (blocking). Where that cannot be read there is room: the task itself will tell.
    #[must_use]
    pub fn has_room(&self) -> bool {
        let agents = super::all().iter();
        agents
            .map(super::Agent::row)
            .find(|row| row.id == self.agent)
            .and_then(|row| row.usage(&row.program, &self.root).ok())
            .is_none_or(|windows| {
                windows
                    .iter()
                    .all(|window| !window.critical && window.pct < crate::router::rank::CEILING)
            })
    }
}

impl Row {
    /// What isolates the login at `root`, as a variable set on the agent's process.
    #[must_use]
    pub fn environment(&self, root: &Path) -> Vec<(String, String)> {
        self.isolation
            .iter()
            .map(|i| (i.variable.clone(), root.to_string_lossy().into_owned()))
            .collect()
    }

    /// The command that signs a login in, as a person types it.
    #[must_use]
    pub fn sign_in_line(&self, root: Option<&Path>) -> Option<String> {
        if self.sign_in.is_empty() {
            return None;
        }
        let mut words: Vec<String> = root
            .map(|root| self.environment(root))
            .unwrap_or_default()
            .iter()
            .map(|(name, value)| format!("{name}={}", crate::model::proc::sh_quote(value)))
            .collect();
        words.extend(self.sign_in.iter().cloned());
        Some(words.join(" "))
    }

    /// The login's windows, read with the row's usage command (blocking).
    ///
    /// # Errors
    ///
    /// The row has no such command, or it failed, or it listed no window.
    pub fn usage(&self, program: &str, root: &Path) -> Result<Vec<Window>, String> {
        if self.usage.is_empty() {
            return Err(format!("{} has no usage to read", self.name));
        }
        let mut command = std::process::Command::new(program);
        command.args(&self.usage).envs(self.environment(root));
        let ran = crate::model::proc::run(&mut command, None, USAGE_LIMIT)
            .map_err(|e| format!("{program} usage: {e}"))?;
        if ran.timed_out {
            return Err(format!("{program} usage timed out"));
        }
        if !ran.ok {
            return Err(format!("{program} usage failed: {}", ran.text()));
        }
        parse_usage(&ran.stdout, now_ms())
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// The windows in a usage command's JSON. The shape is read leniently, because it is unverified:
/// the windows are an array under `windows`, `limits`, `quotas` or `usage` (or the whole output
/// is the array); each has a `name` (or `window`), a percentage used under `used_percent`,
/// `percent_used`, `usage_percent` or `percentage` (0 to 100), a reset as `resets_at`
/// (RFC 3339, or epoch seconds or milliseconds) or `resets_in_seconds`, and optionally a
/// `status`. An entry with no percentage is skipped; an output with no window at all is an
/// error, so a changed format is seen rather than read as an empty account.
///
/// # Errors
///
/// The text is not JSON, or holds no window.
pub fn parse_usage(text: &str, now_ms: f64) -> Result<Vec<Window>, String> {
    let value: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("usage is not JSON: {e}"))?;
    let list = if value.is_array() {
        Some(&value)
    } else {
        ["windows", "limits", "quotas", "usage"]
            .iter()
            .find_map(|k| value.get(k).filter(|v| v.is_array()))
    };
    let windows: Vec<Window> = list
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|entry| window(entry, now_ms))
        .collect();
    if windows.is_empty() {
        return Err("usage lists no window".to_owned());
    }
    Ok(windows)
}

fn window(entry: &Value, now_ms: f64) -> Option<Window> {
    let name = entry
        .get("name")
        .or_else(|| entry.get("window"))
        .and_then(Value::as_str)?;
    let pct = [
        "used_percent",
        "percent_used",
        "usage_percent",
        "percentage",
    ]
    .iter()
    .find_map(|k| entry.get(k).and_then(Value::as_f64))?;
    let resets_at_ms = entry.get("resets_at").and_then(reset_ms).or_else(|| {
        entry
            .get("resets_in_seconds")
            .and_then(Value::as_f64)
            .map(|s| now_ms + s * 1000.0)
    });
    let status = match entry
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("allowed" | "ok") => Some(WindowStatus::Allowed),
        Some("warning") => Some(WindowStatus::Warning),
        Some("rejected" | "exhausted" | "blocked" | "critical") => Some(WindowStatus::Rejected),
        _ => None,
    };
    Some(Window {
        name: window_name(name),
        pct,
        resets_at_ms,
        critical: status == Some(WindowStatus::Rejected),
        status,
        binds: Vec::new(),
        source: WindowSource::Poll,
    })
}

#[allow(clippy::cast_precision_loss)] // epoch milliseconds are far below 2^52
fn reset_ms(value: &Value) -> Option<f64> {
    if let Some(text) = value.as_str() {
        return chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|t| t.timestamp_millis() as f64);
    }
    let n = value.as_f64()?;
    Some(if n > 1e11 { n } else { n * 1000.0 })
}

/// The window names the ranking reads: `fiveHour`, `weekly`, `daily`, else the lowercased name.
fn window_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains('5') && lower.contains("hour") || lower.contains("five") {
        "fiveHour".to_owned()
    } else if lower.contains("week") {
        "weekly".to_owned()
    } else if lower.contains("day") || lower.contains("daily") {
        "daily".to_owned()
    } else {
        lower
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_rows_parse_and_say_where_they_came_from() {
        let rows = parse(ROWS).unwrap();
        assert!(rows.iter().any(|r| !r.off), "something is offered");
        for row in &rows {
            assert!(
                row.source.contains("read 25 Dec 2026"),
                "{}: {}",
                row.id,
                row.source
            );
            assert!(!row.install.is_empty(), "{}", row.id);
            assert!(!row.id.contains(' '), "{}", row.id);
        }
    }

    #[test]
    fn a_broken_row_is_named() {
        let row = |id: &str, program: &str| {
            format!(
                r#"{{"id":"{id}","name":"n","program":"{program}","args":[],"install":"i","source":"s"}}"#
            )
        };
        let table = |rows: &str| format!(r#"{{"agents":[{rows}]}}"#);
        assert!(parse(&table(&row("a", "p"))).is_ok());
        let twice = table(&format!("{},{}", row("a", "p"), row("a", "p")));
        assert!(parse(&twice).unwrap_err().contains("twice"));
        assert!(
            parse(&table(&row("a", "")))
                .unwrap_err()
                .contains("program")
        );
        assert!(parse("{").unwrap_err().contains("agents.json"));
        let misspelt = table(&row("a", "p").replace("\"args\"", "\"argz\""));
        assert!(
            parse(&misspelt).is_err(),
            "a misspelt field is not passed over"
        );
    }

    #[test]
    fn a_login_is_kept_apart_by_its_rows_variable() {
        let rows = parse(ROWS).unwrap();
        let row = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        let root = Path::new("/r/one two");
        assert_eq!(
            row("agy").environment(root),
            [("HOME".to_owned(), "/r/one two".to_owned())]
        );
        assert_eq!(
            row("copilot").sign_in_line(Some(root)).unwrap(),
            "COPILOT_HOME='/r/one two' copilot login"
        );
        assert_eq!(row("opencode").environment(root), []);
        assert_eq!(row("qwen").sign_in_line(None), None);
    }

    #[test]
    fn usage_is_read_in_the_shapes_it_may_have_and_an_empty_one_is_seen() {
        let text = r#"{"windows":[
            {"name":"5-hour","used_percent":12.5,"resets_in_seconds":60,"status":"ok"},
            {"name":"Weekly","percentage":100,"resets_at":"2026-12-26T00:00:00Z","status":"exhausted"},
            {"name":"no number"}]}"#;
        let windows = parse_usage(text, 1000.0).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name, "fiveHour");
        assert_eq!(windows[0].resets_at_ms, Some(61_000.0));
        assert!(!windows[0].critical);
        assert_eq!(windows[1].name, "weekly");
        assert!(windows[1].critical);
        assert!(parse_usage("[]", 0.0).is_err());
        assert!(parse_usage("x", 0.0).is_err());
    }
}
