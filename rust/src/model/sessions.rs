//! `sessions/<id>.json`: one file per running Claude Code session, what it
//! runs on and whether it is routed (src/sessions/store.js, formats spec
//! 2.11). Routed sessions are not refreshers; the rest decide who may refresh
//! a login, so liveness must agree with Node's, `ps` start time included.

use std::io;
use std::path::Path;
use std::process::Command;

use serde_json::{Map, Value};

use crate::model::paths::Home;
use crate::model::store;

const RECORD_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: String,
    pub host: String,
    pub started_at_ms: u64,
    /// The profile it runs as, or `claude` for the default login.
    pub profile: String,
    /// What to show for it, captured at launch.
    pub account: Option<String>,
    /// `<accountUuid>/<orgUuid>` read at launch.
    pub account_key: Option<String>,
    pub config_dir: String,
    pub cwd: String,
    /// It talks to the router with a zcr_ token and holds no login of its own.
    pub routed: bool,
    pub pid: u32,
    /// The child's start time as `ps -o lstart=` prints it, against pid reuse.
    pub start_token: Option<String>,
}

impl SessionRecord {
    /// Node's key order: `version, id, host, startedAt`, the launcher's fields, then `pid, startToken`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("version".into(), RECORD_VERSION.into());
        out.insert("id".into(), self.id.clone().into());
        out.insert("host".into(), self.host.clone().into());
        out.insert("startedAt".into(), self.started_at_ms.into());
        out.insert("profile".into(), self.profile.clone().into());
        out.insert(
            "account".into(),
            self.account.clone().map_or(Value::Null, Value::from),
        );
        out.insert(
            "accountKey".into(),
            self.account_key.clone().map_or(Value::Null, Value::from),
        );
        out.insert("configDir".into(), self.config_dir.clone().into());
        out.insert("cwd".into(), self.cwd.clone().into());
        out.insert("routed".into(), self.routed.into());
        out.insert("pid".into(), self.pid.into());
        if let Some(token) = &self.start_token {
            out.insert("startToken".into(), token.clone().into());
        }
        Value::Object(out)
    }

    fn from_value(value: &Value) -> Option<Self> {
        if value.get("version").and_then(Value::as_u64) != Some(RECORD_VERSION) {
            return None;
        }
        let text = |f: &str| value.get(f).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            id: text("id")?,
            host: text("host").unwrap_or_default(),
            started_at_ms: value.get("startedAt").and_then(Value::as_u64).unwrap_or(0),
            profile: text("profile").unwrap_or_default(),
            account: text("account"),
            account_key: text("accountKey"),
            config_dir: text("configDir").unwrap_or_default(),
            cwd: text("cwd").unwrap_or_default(),
            routed: value.get("routed") == Some(&Value::Bool(true)),
            pid: value
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|p| u32::try_from(p).ok())
                .unwrap_or(0),
            start_token: text("startToken"),
        })
    }

    /// Write it whole: tmp + rename (Node writes in place, so its readers can see
    /// a torn file; ours never leave one), with a temp name not ending `.json`.
    pub fn write(&self, home: &Home) -> io::Result<()> {
        let path = home.sessions().join(format!("{}.json", self.id));
        store::write_json_atomic(&path, &self.to_value(), 0o600)
    }

    pub fn forget(home: &Home, id: &str) -> io::Result<()> {
        match std::fs::remove_file(home.sessions().join(format!("{id}.json"))) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Every recorded session, oldest first (Node's `readSessions`): a file that
/// does not parse is a half-write from a lost machine and is removed; a record
/// of another version is skipped.
#[must_use]
pub fn read_sessions(home: &Home) -> Vec<SessionRecord> {
    let dir = home.sessions();
    let Ok(names) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut records: Vec<SessionRecord> = names
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| read_one(&path))
        .collect();
    records.sort_by(|a, b| {
        a.started_at_ms
            .cmp(&b.started_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    records
}

fn read_one(path: &Path) -> Option<SessionRecord> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        SessionRecord::from_value(&value)
    } else {
        let _ = std::fs::remove_file(path);
        None
    }
}

/// Which records name a process still running (Node's `runningRecords`): the
/// pid must exist, and a record with a start token must match `ps`'s start
/// time for that pid (one `ps` call for all of them).
#[must_use]
pub fn running(records: &[SessionRecord]) -> Vec<bool> {
    let alive: Vec<bool> = records
        .iter()
        .map(|r| crate::model::router_state::pid_alive(r.pid))
        .collect();
    let asked: Vec<String> = records
        .iter()
        .zip(&alive)
        .filter(|(r, there)| **there && r.start_token.is_some())
        .map(|(r, _)| r.pid.to_string())
        .collect();
    let started = if asked.is_empty() {
        Vec::new()
    } else {
        start_times(&asked.join(","))
    };
    records
        .iter()
        .zip(alive)
        .map(|(record, there)| {
            there
                && record.start_token.as_ref().is_none_or(|token| {
                    started
                        .iter()
                        .any(|(pid, when)| *pid == record.pid && when == token)
                })
        })
        .collect()
}

/// `ps -o pid=,lstart= -p <pids>`, parsed as Node parses it: pid, then the
/// start time trimmed. The same binary and locale as Node, so tokens agree.
fn start_times(pids: &str) -> Vec<(u32, String)> {
    let Ok(out) = Command::new("/bin/ps")
        .args(["-o", "pid=,lstart=", "-p", pids])
        .output()
    else {
        return Vec::new();
    };
    parse_lstart(&String::from_utf8_lossy(&out.stdout))
}

fn parse_lstart(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (pid, rest) = line.split_once(char::is_whitespace)?;
            let when = rest.trim();
            (!when.is_empty()).then(|| Some((pid.parse().ok()?, when.to_owned())))?
        })
        .collect()
}

/// The start token for a pid, for a record this side writes (the host, later).
#[must_use]
pub fn start_token(pid: u32) -> Option<String> {
    start_times(&pid.to_string())
        .into_iter()
        .find(|(p, _)| *p == pid)
        .map(|(_, when)| when)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, pid: u32, at: u64) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            host: "h".into(),
            started_at_ms: at,
            profile: "gramini".into(),
            account: Some("me@example.com".into()),
            account_key: Some("a/o".into()),
            config_dir: "/Users/u/.cdeck/profiles/gramini/home".into(),
            cwd: "/work".into(),
            routed: true,
            pid,
            start_token: None,
        }
    }

    #[test]
    fn writes_in_node_order_and_reads_back_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        record("b", 1, 20).write(&home).unwrap();
        record("a", 1, 20).write(&home).unwrap();
        record("c", 1, 10).write(&home).unwrap();
        let ids: Vec<String> = read_sessions(&home).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["c", "a", "b"], "by start time, then id");
        let text = std::fs::read_to_string(home.sessions().join("c.json")).unwrap();
        let keys: Vec<String> = serde_json::from_str::<Map<String, Value>>(&text)
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            keys,
            [
                "version",
                "id",
                "host",
                "startedAt",
                "profile",
                "account",
                "accountKey",
                "configDir",
                "cwd",
                "routed",
                "pid"
            ]
        );
    }

    #[test]
    fn rewrites_a_record_node_wrote_to_the_same_bytes() {
        // Written by Node's recordSession (rust/goldens/node-writers.mjs), host aside.
        let node = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/model/sessions/record.json"
        ));
        let value: Value = serde_json::from_str(node).unwrap();
        let record = SessionRecord::from_value(&value).unwrap();
        assert!(record.routed);
        assert_eq!(
            record.start_token.as_deref(),
            Some("Sat Dec 20 10:00:00 2026")
        );
        let mut ours = serde_json::to_string_pretty(&record.to_value()).unwrap();
        ours.push('\n');
        assert_eq!(ours, node);
    }

    #[test]
    fn removes_a_torn_file_and_skips_another_version() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::create_dir_all(home.sessions()).unwrap();
        std::fs::write(home.sessions().join("torn.json"), "{\"version\":").unwrap();
        std::fs::write(
            home.sessions().join("old.json"),
            "{\"version\":2,\"id\":\"x\"}",
        )
        .unwrap();
        std::fs::write(home.sessions().join("x.json.1.0.tmp"), "{").unwrap();
        assert_eq!(read_sessions(&home), []);
        assert!(
            !home.sessions().join("torn.json").exists(),
            "a torn record goes"
        );
        assert!(
            home.sessions().join("old.json").exists(),
            "another version is left alone"
        );
        assert!(
            home.sessions().join("x.json.1.0.tmp").exists(),
            "a temp file is never read as a record"
        );
    }

    /// Windows has no `ps`: there a process is known by its number alone.
    #[cfg(unix)]
    #[test]
    fn checks_liveness_with_the_start_time_as_node_does() {
        let me = std::process::id();
        let mut live = record("me", me, 1);
        live.start_token = start_token(me);
        assert!(
            live.start_token.is_some(),
            "ps gives this process's start time"
        );
        let mut reused = live.clone();
        reused.start_token = Some("Thu Jan  1 00:00:00 1970".into());
        let dead = record("dead", 999_999_999, 1);
        let untokened = record("plain", me, 1);
        assert_eq!(
            running(&[live, reused, dead, untokened]),
            [true, false, false, true]
        );
        assert_eq!(
            parse_lstart("  123 Sat Dec 20 10:00:00 2026\n  x y\n"),
            [(123, "Sat Dec 20 10:00:00 2026".into())]
        );
    }
}
