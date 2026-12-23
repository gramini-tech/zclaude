//! Who is using which account right now (Node's sessions/index.js, liveness.js
//! and activity.js): the sessions zclaude started (recorded at launch, verified
//! against the process), the ones it did not (a plain `claude`, the editor's
//! extension, found by `ps`), and how long each has been quiet.

use std::path::Path;
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::model::js;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::sessions::{self, SessionRecord};
use serde_json::{Value, json};

/// A session quiet for longer than this is resting rather than working.
const IDLE_AFTER_MS: f64 = 5.0 * 60.0 * 1000.0;
/// The scan of every project directory is capped.
const MAX_PROJECTS: usize = 40;
/// The subcommands that make a claude invocation something other than a session (`claude mcp
/// serve`, `claude auth status`): the first argument, since `ps` cannot tell a prompt's words
/// from arguments, and a prompt only comes after `-p`.
const NOT_A_SESSION_COMMANDS: [&str; 2] = ["mcp", "auth"];
/// The flags that do the same (a helper that never ends, a one-line answer), looked for in what
/// comes before `-p`, never in the prompt after it.
const NOT_A_SESSION_FLAGS: [&str; 3] = ["--chrome-native-host", "--version", "-v"];

/// One running session, as `zclaude sessions --json` lists it.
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
    /// False for one zclaude did not start.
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

/// Claude Code's directory name for a working directory: every character that
/// is not a letter or a digit becomes a dash.
fn project_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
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
    let own = newest_in(&projects.join(project_slug(cwd)));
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

/// Every session zclaude recorded that still runs, the dead records cleared away.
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

fn ps(args: &[&str]) -> String {
    Command::new("/bin/ps")
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The words of a command line as `ps` prints it (it shows a script's arguments
/// unquoted, so this is a best effort, which is all a census needs).
fn words(command: &str) -> Vec<&str> {
    command.split_whitespace().collect()
}

/// Whether a command line runs the claude CLI as a session: its program is `claude`
/// (the native binary) or `claude.js` under `node` (the npm install), and it is not one of
/// [`NOT_A_SESSION_COMMANDS`] or [`NOT_A_SESSION_FLAGS`]. The desktop app is not the CLI.
fn is_claude_cli(command: &str) -> bool {
    let words = words(command);
    let Some((program, mut args)) = words.split_first() else {
        return false;
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    let cli = match name {
        "claude" => true,
        // `node /x/claude.js -p hi`: the script is the program; what follows is its arguments.
        "node" => match args.split_first() {
            Some((script, rest)) if script.rsplit('/').next() == Some("claude.js") => {
                args = rest;
                true
            }
            _ => false,
        },
        // zclaude itself (the launcher, or the editor wrapper `zclaude exec --wrapper -- .../claude`)
        // names claude in its arguments; the session is the claude it started, recorded on its own.
        _ => false,
    };
    let subcommand = args
        .first()
        .is_some_and(|first| NOT_A_SESSION_COMMANDS.contains(first));
    let flagged = args
        .iter()
        .take_while(|a| !matches!(**a, "-p" | "--print"))
        .any(|a| NOT_A_SESSION_FLAGS.contains(a));
    cli && !subcommand && !flagged
}

/// What `ps` prints of this user's processes only, `columns` being its `-o` list: another
/// user's claude is never counted as an "outside" session on this account. (`-ax` would list
/// everyone's: `-U` is added to what `-a` and `-x` select, not taken from it.)
fn own_processes(columns: &str) -> String {
    ps(&["-U", &uid(), "-o", columns])
}

/// How long one listing of the machine's processes serves.
const LISTING_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// This user's processes, as listed within [`LISTING_FOR`]. Listing them is the dearest thing a
/// sessions read does (100 ms with 800 processes) and only finds sessions zclaude did not start,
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
    let listing = own_processes("pid=,command=");
    *last = Some((std::time::Instant::now(), listing.clone()));
    listing
}

/// The account's own id.
#[cfg(unix)]
fn uid() -> String {
    nix::unistd::Uid::current().as_raw().to_string()
}

#[cfg(not(unix))]
fn uid() -> String {
    String::new()
}

/// Every claude CLI process in a `ps -o pid=,command=` listing.
fn claude_processes(listing: &str) -> Vec<u32> {
    listing
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;
            let pid: u32 = pid.parse().ok().filter(|_| pid.len() <= 10)?;
            is_claude_cli(command).then_some(pid)
        })
        .collect()
}

/// The `CLAUDE_CONFIG_DIR` a running process was started with: a path, `Some("")`
/// for none (the default login), `None` when its environment cannot be read.
/// macOS appends the environment to `ps -E`'s command line, so a value is
/// matched against the directories it could be (the known profile directories).
fn process_config_dir(pid: u32, known: &[String]) -> Option<String> {
    if cfg!(target_os = "linux") {
        let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let entry = text
            .split('\0')
            .find_map(|l| l.strip_prefix("CLAUDE_CONFIG_DIR="));
        return Some(entry.unwrap_or_default().to_owned());
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = ps(&["-wwE", "-o", "command=", "-p", &pid.to_string()]);
    let out = out.trim();
    if out.is_empty() {
        return None;
    }
    let marker = " CLAUDE_CONFIG_DIR=";
    let Some(at) = out.find(marker) else {
        return Some(String::new());
    };
    let rest = out.get(at + marker.len()..)?;
    let mut by_length: Vec<&String> = known.iter().collect();
    by_length.sort_by_key(|d| std::cmp::Reverse(d.len()));
    let exact = by_length.into_iter().find(|dir| {
        rest == dir.as_str()
            || rest
                .strip_prefix(dir.as_str())
                .is_some_and(|r| r.starts_with(' '))
    });
    Some(exact.map_or_else(
        || rest.split(' ').next().unwrap_or_default().to_owned(),
        Clone::clone,
    ))
}

/// Sessions zclaude did not start, attributed by the config directory each was
/// started with: a profile's directory is that profile, none is the default
/// login, and an environment that cannot be read is unattributed.
fn untracked_sessions(ours: &[Live], profiles: &[(String, String)], listing: &str) -> Vec<Live> {
    let known: Vec<String> = profiles.iter().map(|(_, dir)| dir.clone()).collect();
    let me = std::process::id();
    claude_processes(listing)
        .into_iter()
        .filter(|pid| *pid != me && ours.iter().all(|s| s.pid != *pid))
        .map(|pid| {
            let owner = process_config_dir(pid, &known).and_then(|dir| {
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

/// Everything running on this machine: what zclaude started, then what it did not.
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

/// The body of `GET sessions`: what `zclaude sessions --json` prints.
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
    fn a_claude_cli_is_told_from_the_desktop_app_and_helpers() {
        assert!(is_claude_cli("/Users/u/.local/bin/claude --resume"));
        assert!(is_claude_cli("claude"));
        assert!(is_claude_cli("node /x/claude.js -p hi"));
        assert!(!is_claude_cli(
            "/Applications/Claude.app/Contents/MacOS/Claude"
        ));
        assert!(!is_claude_cli("claude mcp serve"));
        assert!(!is_claude_cli("claude --chrome-native-host"));
        assert!(!is_claude_cli("/usr/bin/claudette"));
        assert!(!is_claude_cli("vim notes-about-claude"));
        assert!(
            !is_claude_cli(
                "/Users/u/.zclaude/bin/zclaude exec --wrapper -- /Users/u/.vscode/extensions/anthropic.claude-code-2/resources/native-binary/claude"
            ),
            "the editor wrapper is zclaude, its claude child is the session"
        );
        assert!(!is_claude_cli(
            "/opt/homebrew/bin/node /Users/u/.zclaude/app/bin/zclaude.js exec --wrapper -- /x/claude"
        ));
        assert!(is_claude_cli(
            "/Users/u/.vscode/extensions/anthropic.claude-code-2/resources/native-binary/claude --settings /s.json"
        ));
    }

    #[test]
    fn the_process_listing_yields_pids_only_for_sessions() {
        let listing = "  101 /bin/zsh -l\n  202 /Users/u/.local/bin/claude -c\n  303 claude auth status\n  304 /bin/tail -f /var/log/claude\n  305 less /home/u/work/claude\n  306 claude -p add a mcp serve command\n";
        assert_eq!(claude_processes(listing), vec![202, 306]);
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
            project_slug("/Users/me/work.x/zclaude"),
            "-Users-me-work-x-zclaude"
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

    #[test]
    fn only_a_real_session_is_counted_whatever_the_prompt_says() {
        let cases = [
            (
                "/Users/u/.local/bin/claude -p explain the auth flow in this repo",
                true,
            ),
            ("claude --model opus -p fix the oauth login", true),
            ("claude -p add a mcp serve command to the cli", true),
            ("tail -f /var/log/claude", false),
            ("less /home/u/work/claude", false),
            ("/Users/u/.local/bin/claude", true),
        ];
        for (cmd, want) in cases {
            assert_eq!(is_claude_cli(cmd), want, "{cmd}");
        }
        let listing = cases
            .iter()
            .map(|(cmd, _)| format!("  1 {cmd}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(claude_processes(&listing), vec![1, 1, 1, 1]);
    }

    #[cfg(unix)]
    #[test]
    fn the_census_lists_only_this_users_processes() {
        let owners = own_processes("ruid=");
        let mine = uid();
        let seen: Vec<&str> = owners.split_whitespace().collect();
        assert!(!seen.is_empty(), "this test process is listed");
        assert!(
            seen.iter().all(|u| *u == mine),
            "{seen:?} are not all {mine}"
        );
    }
}
