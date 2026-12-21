//! The ledger: one row per answered request, appended to
//! `<home>/router/ledger.jsonl`, which `zclaude router status` and `log`, the
//! ranking and VS Code read (Node's router/ledger.js and ledger-file.js, as
//! of 0.6.6: the whitelist plus the move and auto-mode marks).

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Past this the file is renamed to `.1` (replacing the previous one) before the next append.
const ROTATE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

/// One row, the fields Node keeps, in its order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent flags, each a field of Node's JSON
pub struct Row {
    /// When the request started, epoch ms.
    pub at: u64,
    /// The tier the request was routed as (`T1` to `T5`).
    pub tier: String,
    /// The table's target name.
    pub target: Option<String>,
    /// Who answered: `own login`, a profile, a Z.ai profile, an endpoint.
    pub via: Option<String>,
    pub kind: Option<String>,
    pub session: Option<String>,
    pub account: Option<String>,
    pub attempts: u64,
    pub model: Option<String>,
    pub status: u16,
    pub ms: u64,
    pub usage: Option<Usage>,
    pub error: Option<String>,
    pub moved: bool,
    pub cross_org: bool,
    pub dropped: u64,
    pub command_check: bool,
    pub unchecked: bool,
    /// A subagent's request: its type, as the main agent's Agent call named it.
    pub agent: Option<String>,
    /// The role that type works in (roles.json's map).
    pub role: Option<String>,
}

impl Row {
    #[must_use]
    pub fn to_value(&self) -> Value {
        let text = |v: &Option<String>| v.clone().map_or(Value::Null, Value::from);
        let mut out = Map::new();
        out.insert("at".into(), self.at.into());
        out.insert("tier".into(), self.tier.clone().into());
        out.insert("target".into(), text(&self.target));
        out.insert("via".into(), text(&self.via));
        out.insert("kind".into(), text(&self.kind));
        out.insert("session".into(), text(&self.session));
        out.insert("account".into(), text(&self.account));
        out.insert("attempts".into(), self.attempts.into());
        out.insert("model".into(), text(&self.model));
        out.insert("status".into(), self.status.into());
        out.insert("ms".into(), self.ms.into());
        out.insert(
            "usage".into(),
            self.usage.as_ref().map_or(Value::Null, |u| {
                serde_json::json!({ "input": u.input, "output": u.output, "cacheRead": u.cache_read, "cacheCreation": u.cache_creation })
            }),
        );
        out.insert("error".into(), text(&self.error));
        // Node's moveMarks: kept only where set.
        if self.moved {
            out.insert("moved".into(), true.into());
        }
        if self.cross_org {
            out.insert("crossOrg".into(), true.into());
        }
        if self.dropped > 0 {
            out.insert("dropped".into(), self.dropped.into());
        }
        if self.command_check {
            out.insert("commandCheck".into(), true.into());
        }
        if self.unchecked {
            out.insert("unchecked".into(), true.into());
        }
        // Rust's marks, after Node's fields and only where set, so a main agent's row is Node's.
        if let Some(agent) = &self.agent {
            out.insert("agent".into(), agent.clone().into());
        }
        if let Some(role) = &self.role {
            out.insert("role".into(), role.clone().into());
        }
        Value::Object(out)
    }

    /// The line Node appends: compact JSON and a newline.
    #[must_use]
    pub fn line(&self) -> String {
        let mut line = self.to_value().to_string();
        line.push('\n');
        line
    }
}

/// Node's `errorSummary`: `<type>: <message, first 280>` from an error body,
/// else the text's first 300 characters (UTF-16 units in Node; characters here).
#[must_use]
pub fn error_summary(text: &str) -> Option<String> {
    if let Ok(body) = serde_json::from_str::<Value>(text)
        && let Some(message) = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
    {
        let kind = body
            .pointer("/error/type")
            .and_then(Value::as_str)
            .unwrap_or("error");
        let cut: String = message.chars().take(280).collect();
        return Some(format!("{kind}: {cut}"));
    }
    let cut: String = text.chars().take(300).collect();
    (!cut.is_empty()).then_some(cut)
}

#[must_use]
pub fn ledger_path(home: &Path) -> PathBuf {
    home.join("router").join("ledger.jsonl")
}

/// Node's `appendLedgerEntry`: rotate past 2 MiB, append one line. Never fails
/// the request it describes: errors are logged and dropped.
pub fn append(home: &Path, row: &Row) {
    let path = ledger_path(home);
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            make_private_dir(dir)?;
        }
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > ROTATE_BYTES) {
            let mut rotated = path.clone().into_os_string();
            rotated.push(".1");
            let _ = std::fs::rename(&path, rotated);
        }
        let mut file = open_append(&path)?;
        // One write call per line, so concurrent routers interleave whole lines.
        file.write_all(row.line().as_bytes())
    })();
    if let Err(error) = result {
        tracing::debug!(%error, "ledger entry not written");
    }
}

/// Node's `readLedgerFile`: `.1` then the current file, torn lines skipped, the last `limit` newest first.
#[must_use]
pub fn read_recent(home: &Path, limit: usize) -> Vec<Value> {
    let path = ledger_path(home);
    let mut rotated = path.clone().into_os_string();
    rotated.push(".1");
    let text: String = [PathBuf::from(rotated), path]
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .collect();
    let rows: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    rows.into_iter().rev().take(limit).collect()
}

#[cfg(unix)]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

#[cfg(not(unix))]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagents_row_carries_its_type_and_role_and_a_main_row_stays_nodes() {
        let main = Row {
            at: 1,
            tier: "T2".into(),
            status: 200,
            ..Row::default()
        };
        let line = main.line();
        assert!(!line.contains("\"role\"") && !line.contains("\"agent\""));
        let sub = Row {
            agent: Some("Explore".into()),
            role: Some("researcher".into()),
            ..main
        };
        let value = sub.to_value();
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(keys[keys.len() - 2..], ["agent", "role"]);
        assert_eq!(value["role"], "researcher");
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), &sub);
        assert_eq!(read_recent(dir.path(), 1)[0]["agent"], "Explore");
    }
}
