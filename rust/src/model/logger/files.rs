//! Run log files: where they live, how they are named, which are kept, and
//! how a stored log is read back (Node's logger.js `logsDir`, `listLogs`,
//! `prune`, `readLog`, `formatEntry`).

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike as _, Local, Timelike as _};
use serde_json::Value;

use crate::model::env::Env;
use crate::model::paths::zclaude_home;

/// Run logs written to within this are kept whatever the count: an incident is
/// read from the hour it happened, and a burst of runs once pushed the minutes
/// before an outage out of a count of thirty (19 Dec 2026).
const RECENT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Bounds the directory when something runs zclaude in a loop.
const MAX_RUN_LOGS: usize = 1000;
/// How many run logs are kept when `ZCLAUDE_LOG_KEEP` does not say.
pub const DEFAULT_KEEP: usize = 30;

/// `ZCLAUDE_LOG_DIR`, else `<home>/logs`; `None` when no home can be found.
#[must_use]
pub fn logs_dir(env: &Env) -> Option<PathBuf> {
    match env.pick("ZCLAUDE_LOG_DIR") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => zclaude_home(env).ok().map(|home| home.join("logs")),
    }
}

/// How many run logs to keep: `ZCLAUDE_LOG_KEEP` when it is a positive number.
#[must_use]
pub fn keep_count(env: &Env) -> usize {
    env.get("ZCLAUDE_LOG_KEEP")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|n| *n >= 1.0)
        .map_or(DEFAULT_KEEP, |n| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let keep = n.floor() as usize;
            keep
        })
}

/// `zclaude-YYYYMMDD-HHMMSS-mmm-<pid>.log` in local time.
#[must_use]
pub fn run_log_name(at: &DateTime<Local>, pid: u32) -> String {
    format!(
        "zclaude-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}-{pid}.log",
        at.year(),
        at.month(),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.timestamp_subsec_millis().min(999)
    )
}

fn is_run_log_name(name: &str) -> bool {
    let Some(inner) = name
        .strip_prefix("zclaude-")
        .and_then(|n| n.strip_suffix(".log"))
    else {
        return false;
    };
    let parts: Vec<&str> = inner.split('-').collect();
    (3..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The run logs in `dir`, newest first.
#[must_use]
pub fn list_logs_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_run_log_name(name))
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// The run logs of this home, newest first.
#[must_use]
pub fn list_logs(env: &Env) -> Vec<PathBuf> {
    logs_dir(env).map_or_else(Vec::new, |dir| list_logs_in(&dir))
}

/// When a run log was last written (milliseconds since the epoch), 0 when that cannot be read. Its
/// name says when the run started, which is no measure of a daemon's: its log is days old by name
/// and minutes old by content.
fn written_at(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// Delete the run logs past the `keep` last written that nothing has written to for
/// [`RECENT_MS`], and any past [`MAX_RUN_LOGS`]. A running daemon writes all day, so its log is
/// never one of them.
pub fn prune(dir: &Path, keep: usize, now_ms: i64) {
    let mut logs: Vec<(i64, PathBuf)> = list_logs_in(dir)
        .into_iter()
        .map(|path| (written_at(&path), path))
        .collect();
    logs.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (index, (at, path)) in logs.into_iter().enumerate() {
        if index >= keep.max(1) && (index >= MAX_RUN_LOGS || now_ms - at >= RECENT_MS) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Parse a run log into entries; a malformed line becomes `{"raw": line}`.
pub fn read_log(path: &Path) -> std::io::Result<Vec<Value>> {
    Ok(fs::read_to_string(path)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|_| serde_json::json!({ "raw": line }))
        })
        .collect())
}

/// One human-readable line for an entry.
#[must_use]
pub fn format_entry(entry: &Value) -> String {
    if let Some(raw) = entry.get("raw").and_then(Value::as_str) {
        return raw.to_owned();
    }
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
    let mut rest = entry.as_object().cloned().unwrap_or_default();
    for key in ["ts", "t", "level", "cat", "msg", "seq"] {
        rest.shift_remove(key);
    }
    let clock = text("ts").get(11..23).unwrap_or_default();
    let offset = entry
        .get("t")
        .and_then(Value::as_f64)
        .map_or_else(String::new, |t| format!("+{:.3}s", t / 1000.0));
    let extra = if rest.is_empty() {
        String::new()
    } else {
        format!(" {}", Value::Object(rest))
    };
    format!(
        "{clock} {offset:>9} {:<5} {:<9} {}{extra}",
        text("level"),
        text("cat"),
        text("msg")
    )
    .trim_end()
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn names_a_run_log_as_node_does() {
        let when = at(2026, 12, 20, 9, 5, 3) + chrono::Duration::milliseconds(42);
        assert_eq!(
            run_log_name(&when, 777),
            "zclaude-20261220-090503-042-777.log"
        );
        assert!(is_run_log_name("zclaude-20261220-090503-042-777.log"));
        assert!(is_run_log_name("zclaude-20261220-090503-042.log"));
        assert!(!is_run_log_name("zclaude-20261220.log"));
        assert!(!is_run_log_name("zclaude-2026-12-ab-1.log"));
        assert!(!is_run_log_name("other.log"));
    }

    /// A log last written at `when`.
    fn write_log(path: &Path, when: DateTime<Local>) {
        fs::write(path, "").unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(when.into()).unwrap();
    }

    fn touch_logs(dir: &Path, count: usize, newest: DateTime<Local>, step_hours: i64) {
        for i in 0..count {
            let when = newest - chrono::Duration::hours(step_hours * i64::try_from(i).unwrap());
            write_log(&dir.join(run_log_name(&when, 1)), when);
        }
    }

    #[test]
    fn keeps_the_newest_and_everything_from_the_last_week() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(2026, 12, 20, 12, 0, 0);
        // 10 logs an hour apart (all recent) and 5 eight days old.
        touch_logs(dir.path(), 10, now, 1);
        touch_logs(dir.path(), 5, now - chrono::Duration::days(8), 1);
        fs::write(dir.path().join("notes.txt"), "").unwrap();
        prune(dir.path(), 3, now.timestamp_millis());
        let kept = list_logs_in(dir.path());
        assert_eq!(kept.len(), 10, "the old five went, the recent ten stayed");
        assert!(dir.path().join("notes.txt").exists());
        prune(
            dir.path(),
            3,
            (now + chrono::Duration::days(8)).timestamp_millis(),
        );
        assert_eq!(
            list_logs_in(dir.path()).len(),
            3,
            "a week on, only the count stays"
        );
    }

    /// The daemon's log carries the name of the day it started and is written to for as long as it
    /// runs: later runs never push it out (mbp, 23 Dec: hours from losing the log of a watched daemon).
    #[test]
    fn a_running_daemons_log_is_never_pruned_however_long_ago_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(2026, 12, 20, 12, 0, 0);
        let daemon = dir
            .path()
            .join(run_log_name(&(now - chrono::Duration::days(20)), 7));
        write_log(&daemon, now - chrono::Duration::minutes(1));
        touch_logs(dir.path(), 40, now - chrono::Duration::days(8), 1);
        prune(dir.path(), 3, now.timestamp_millis());
        assert!(daemon.exists());
        assert_eq!(list_logs_in(dir.path()).len(), 3);
    }

    #[test]
    fn a_keep_of_zero_still_keeps_this_runs_log() {
        let dir = tempfile::tempdir().unwrap();
        let now = at(2026, 12, 20, 12, 0, 0);
        touch_logs(dir.path(), 4, now - chrono::Duration::days(30), 1);
        prune(dir.path(), 0, now.timestamp_millis());
        assert_eq!(list_logs_in(dir.path()).len(), 1);
    }

    #[test]
    fn keep_comes_from_the_environment() {
        assert_eq!(keep_count(&Env::from_pairs([])), DEFAULT_KEEP);
        assert_eq!(
            keep_count(&Env::from_pairs([("ZCLAUDE_LOG_KEEP", "7.9")])),
            7
        );
        assert_eq!(
            keep_count(&Env::from_pairs([("ZCLAUDE_LOG_KEEP", "0")])),
            DEFAULT_KEEP
        );
        assert_eq!(
            keep_count(&Env::from_pairs([("ZCLAUDE_LOG_KEEP", "x")])),
            DEFAULT_KEEP
        );
    }

    #[test]
    fn reads_back_and_formats_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        fs::write(
            &path,
            "{\"ts\":\"2026-12-20T10:11:12.345Z\",\"t\":1500,\"seq\":2,\"level\":\"info\",\"cat\":\"auth\",\"msg\":\"hello\",\"n\":1}\nnot json\n\n",
        )
        .unwrap();
        let entries = read_log(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            format_entry(entries.first().unwrap()),
            "10:11:12.345   +1.500s info  auth      hello {\"n\":1}"
        );
        assert_eq!(format_entry(entries.get(1).unwrap()), "not json");
    }
}
