//! Who is using which account right now (Node's sessions/index.js, liveness.js
//! and activity.js): the sessions cdeck started (recorded at launch, verified
//! against the process), the ones it did not (a plain `claude`, the editor's
//! extension, found by `ps`), and how long each has been quiet.

use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::harness::processes;
use crate::model::js;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::sessions::{self, SessionRecord};
use serde_json::{Value, json};

/// A session quiet for longer than this is resting rather than working.
const IDLE_AFTER_MS: f64 = 5.0 * 60.0 * 1000.0;
/// The scan of every project directory is capped.
const MAX_PROJECTS: usize = 40;

/// One running session, as `cdeck sessions --json` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub id: String,
    pub profile: Option<String>,
    pub account: Option<String>,
    pub account_key: Option<String>,
    pub pid: u32,
    pub cwd: Option<String>,
    pub started_at: u64,
    pub host: Option<String>,
    pub routed: bool,
    pub last_active_at: f64,
    pub state: &'static str,
    /// False for one cdeck did not start.
    pub tracked: bool,
}

impl Live {
    /// Node's key order, which differs between a tracked and an untracked session.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let text = |t: &Option<String>| t.clone().map_or(Value::Null, Value::from);
        if self.tracked {
            json!({
                "id": self.id, "profile": text(&self.profile), "account": text(&self.account),
                "accountKey": text(&self.account_key), "pid": self.pid, "cwd": text(&self.cwd),
                "startedAt": self.started_at, "host": text(&self.host), "routed": self.routed,
                "lastActiveAt": js::number_value(self.last_active_at), "state": self.state, "tracked": true,
            })
        } else {
            json!({
                "id": self.id, "profile": text(&self.profile), "account": null, "accountKey": null,
                "pid": self.pid, "cwd": null, "routed": false, "startedAt": 0, "host": null,
                "lastActiveAt": 0, "state": self.state, "tracked": false,
            })
        }
    }
}

/// What a session's last write says about it: working while the transcript moved lately.
fn activity_state(last_active_at: f64, started_at: u64, now: f64) -> &'static str {
    #[allow(clippy::cast_precision_loss)]
    let at = if last_active_at > 0.0 {
        last_active_at
    } else {
        started_at as f64
    };
    if now - at < IDLE_AFTER_MS {
        "working"
    } else {
        "idle"
    }
}

#[allow(clippy::cast_precision_loss)]
fn mtime_ms(path: &Path) -> f64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| {
            // Node's `mtimeMs`: whole milliseconds and the sub-millisecond rest added apart.
            let nanos = d.subsec_nanos();
            d.as_secs() as f64 * 1000.0
                + f64::from(nanos / 1_000_000)
                + f64::from(nanos % 1_000_000) / 1e6
        })
}

fn newest_in(dir: &Path) -> f64 {
    let Ok(names) = std::fs::read_dir(dir) else {
        return 0.0;
    };
    names
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .map(|p| mtime_ms(&p))
        .fold(0.0, f64::max)
}

/// The last time this session's account wrote a transcript, as epoch ms, or 0:
/// its own working directory's project first, then (capped) every project.
fn last_activity(config_dir: &str, cwd: &str) -> f64 {
    let projects = Path::new(config_dir).join("projects");
    let own = newest_in(&projects.join(crate::harness::slug_of(cwd)));
    if own > 0.0 {
        return own;
    }
    let Ok(names) = std::fs::read_dir(&projects) else {
        return 0.0;
    };
    let mut dirs: Vec<_> = names.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    dirs.iter()
        .take(MAX_PROJECTS)
        .map(|d| newest_in(d))
        .fold(0.0, f64::max)
}

/// Every session cdeck recorded that still runs, the dead records cleared away.
#[must_use]
pub fn live_sessions(home: &Home, now: f64, reap: bool) -> Vec<Live> {
    let records = sessions::read_sessions(home);
    let alive = sessions::running(&records);
    let mut live = Vec::new();
    for (record, there) in records.into_iter().zip(alive) {
        if !there {
            if reap {
                let _ = SessionRecord::forget(home, &record.id);
            }
            continue;
        }
        let last = last_activity(&record.config_dir, &record.cwd);
        live.push(Live {
            state: activity_state(last, record.started_at_ms, now),
            id: record.id,
            profile: Some(record.profile),
            account: record.account,
            account_key: record.account_key,
            pid: record.pid,
            cwd: Some(record.cwd),
            started_at: record.started_at_ms,
            host: Some(record.host),
            routed: record.routed,
            last_active_at: last,
            tracked: true,
        });
    }
    live
}

/// How long one listing of the machine's processes serves.
const LISTING_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// This user's processes, as listed within [`LISTING_FOR`]. Listing them is the dearest thing a
/// sessions read does (100 ms with 800 processes) and only finds sessions cdeck did not start,
/// while every open window asks on every change. A pid in it may have gone since.
fn recent_listing() -> String {
    static LAST: std::sync::Mutex<Option<(std::time::Instant, String)>> =
        std::sync::Mutex::new(None);
    // Held while listing, so windows asking together share one.
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, listing)) = last.as_ref()
        && at.elapsed() < LISTING_FOR
    {
        return listing.clone();
    }
    let listing = processes::listing(&processes::system_ps).unwrap_or_default();
    *last = Some((std::time::Instant::now(), listing.clone()));
    listing
}

/// Sessions cdeck did not start, attributed by the config directory each was
/// started with: a profile's directory is that profile, none is the default
/// login, and an environment that cannot be read is unattributed.
fn untracked_sessions(ours: &[Live], profiles: &[(String, String)], listing: &str) -> Vec<Live> {
    let known: Vec<String> = profiles.iter().map(|(_, dir)| dir.clone()).collect();
    let me = std::process::id();
    processes::sessions_in(listing)
        .into_iter()
        .filter(|pid| *pid != me && ours.iter().all(|s| s.pid != *pid))
        .map(|pid| {
            let owner = processes::config_dir(pid, &known, &processes::system_ps).and_then(|dir| {
                if dir.is_empty() {
                    Some("claude".to_owned())
                } else {
                    profiles
                        .iter()
                        .find(|(_, d)| *d == dir)
                        .map(|(name, _)| name.clone())
                }
            });
            Live {
                id: format!("pid:{pid}"),
                profile: owner,
                account: None,
                account_key: None,
                pid,
                cwd: None,
                started_at: 0,
                host: None,
                routed: false,
                last_active_at: 0.0,
                state: "unknown",
                tracked: false,
            }
        })
        .collect()
}

/// Everything running on this machine: what cdeck started, then what it did not.
#[must_use]
pub fn all_sessions(home: &Home, cwd: &Path, now: f64) -> Vec<Live> {
    let ours = live_sessions(home, now, true);
    let (registry, _) = Registry::read(&home.registry(), cwd);
    let profiles: Vec<(String, String)> = registry
        .profiles
        .iter()
        .filter_map(|p| Some((p.name.clone(), p.dir()?.to_owned())))
        .collect();
    let others = untracked_sessions(&ours, &profiles, &recent_listing())
        .into_iter()
        .filter(|s| crate::model::router_state::pid_alive(s.pid));
    ours.into_iter().chain(others).collect()
}

/// Sessions grouped by a key, in first-seen order, with how many are in each state
/// (Node's `countBy`): `[[key, {working, idle, unknown, total, newest}], ...]`.
#[must_use]
pub fn count_by(sessions: &[Live], key_of: impl Fn(&Live) -> Option<&str>) -> Value {
    struct Entry {
        key: String,
        working: u64,
        idle: u64,
        unknown: u64,
        total: u64,
        newest: f64,
    }
    let mut entries: Vec<Entry> = Vec::new();
    for session in sessions {
        let Some(key) = key_of(session).filter(|k| !k.is_empty()) else {
            continue;
        };
        let at = entries
            .iter()
            .position(|e| e.key == key)
            .unwrap_or_else(|| {
                entries.push(Entry {
                    key: key.to_owned(),
                    working: 0,
                    idle: 0,
                    unknown: 0,
                    total: 0,
                    newest: 0.0,
                });
                entries.len() - 1
            });
        let Some(entry) = entries.get_mut(at) else {
            continue;
        };
        match session.state {
            "working" => entry.working += 1,
            "idle" => entry.idle += 1,
            _ => entry.unknown += 1,
        }
        entry.total += 1;
        #[allow(clippy::cast_precision_loss)]
        let seen = if session.last_active_at > 0.0 {
            session.last_active_at
        } else {
            session.started_at as f64
        };
        entry.newest = entry.newest.max(seen);
    }
    Value::Array(
        entries
            .into_iter()
            .map(|e| {
                json!([e.key, {
                    "working": e.working, "idle": e.idle, "unknown": e.unknown,
                    "total": e.total, "newest": js::number_value(e.newest),
                }])
            })
            .collect(),
    )
}

/// The body of `GET sessions`: what `cdeck sessions --json` prints.
#[must_use]
pub fn overview(sessions: &[Live]) -> Value {
    json!({
        "sessions": sessions.iter().map(Live::to_value).collect::<Vec<_>>(),
        "byProfile": count_by(sessions, |s| s.profile.as_deref()),
        "byAccount": count_by(sessions, |s| s.account_key.as_deref()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, pid: u32, start_token: Option<String>) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            host: "h".into(),
            started_at_ms: 1_000,
            profile: "work".into(),
            account: Some("me@example.com".into()),
            account_key: Some("a-1/o-1".into()),
            config_dir: "/nowhere".into(),
            cwd: "/work".into(),
            routed: true,
            pid,
            start_token,
        }
    }

    #[test]
    fn a_running_session_is_listed_and_a_dead_record_is_cleared_away() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let me = std::process::id();
        record("alive", me, sessions::start_token(me))
            .write(&home)
            .unwrap();
        record("dead", 999_999, None).write(&home).unwrap();
        record("reused", me, Some("Mon Jan  1 00:00:00 1990".into()))
            .write(&home)
            .unwrap();
        let live = live_sessions(&home, 1_000_000.0, true);
        let ids: Vec<&str> = live.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["alive"],
            "a reused pid with another start time is not the session"
        );
        assert_eq!(
            live.first().map(|s| (s.routed, s.state)),
            Some((true, "idle"))
        );
        let left: Vec<_> = std::fs::read_dir(home.sessions()).unwrap().collect();
        assert_eq!(left.len(), 1, "the dead and the reused records are removed");
    }

    #[test]
    fn a_tracked_session_serialises_in_nodes_key_order_and_an_untracked_in_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let me = std::process::id();
        record("alive", me, None).write(&home).unwrap();
        let tracked = live_sessions(&home, 1_000_000.0, false)
            .remove(0)
            .to_value();
        let keys: Vec<&str> = tracked
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "profile",
                "account",
                "accountKey",
                "pid",
                "cwd",
                "startedAt",
                "host",
                "routed",
                "lastActiveAt",
                "state",
                "tracked"
            ]
        );
        let outside = untracked_sessions(&[], &[], "  42 /Users/u/.local/bin/claude -c\n")
            .remove(0)
            .to_value();
        let keys: Vec<&str> = outside
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "profile",
                "account",
                "accountKey",
                "pid",
                "cwd",
                "routed",
                "startedAt",
                "host",
                "lastActiveAt",
                "state",
                "tracked"
            ]
        );
    }

    #[test]
    fn a_session_is_working_until_five_quiet_minutes() {
        assert_eq!(
            activity_state(1_000_000.0, 0, 1_000_000.0 + 299_000.0),
            "working"
        );
        assert_eq!(
            activity_state(1_000_000.0, 0, 1_000_000.0 + 300_000.0),
            "idle"
        );
        assert_eq!(activity_state(0.0, 100_000, 100_000.0 + 10.0), "working");
    }

    #[test]
    fn claude_codes_project_slug_replaces_everything_but_letters_and_digits() {
        assert_eq!(
            crate::harness::slug_of("/Users/me/work.x/cdeck"),
            "-Users-me-work-x-cdeck"
        );
    }

    #[test]
    fn groups_count_states_and_keep_first_seen_order() {
        let session = |profile: Option<&str>, state: &'static str, last: f64| Live {
            id: "x".into(),
            profile: profile.map(str::to_owned),
            account: None,
            account_key: None,
            pid: 1,
            cwd: None,
            started_at: 5,
            host: None,
            routed: false,
            last_active_at: last,
            state,
            tracked: true,
        };
        let all = [
            session(Some("work"), "working", 90.0),
            session(Some("home"), "idle", 0.0),
            session(Some("work"), "unknown", 10.0),
            session(None, "idle", 0.0),
        ];
        let grouped = count_by(&all, |s| s.profile.as_deref());
        assert_eq!(
            grouped,
            json!([
                ["work", {"working": 1, "idle": 0, "unknown": 1, "total": 2, "newest": 90}],
                ["home", {"working": 0, "idle": 1, "unknown": 0, "total": 1, "newest": 5}],
            ])
        );
    }
}
