//! Which profiles have a Claude Code session running that refreshes their
//! login itself (Node's `busyProfiles` over sessions/index.js and liveness.js).
//!
//! Not knowing is never "none": the one reading that must not let a refresh
//! go ahead underneath a session is a session list that could not be read, so
//! that case is `None`, which callers treat as every profile busy.
//!
//! A routed session is left out, and only a routed one. It holds the profile's
//! login too, but asks for models with the router's, so its own can stay unused
//! for days; if it counted, its account would lapse while it sits there. Renewing
//! runs hours before the login ends, and Claude Code refreshes only one that has
//! ended, after reading the store again. Measured from 22 to 24 Dec 2026 with five
//! routed sessions open: 48 renewals, and no session refreshed a login itself.

use std::collections::BTreeSet;
use std::process::Command;

use crate::model::paths::Home;
use crate::model::sessions;

const NOT_A_SESSION: [&str; 4] = ["--chrome-native-host", "mcp serve", "--version", "auth "];

/// `ps` with these arguments: its stdout, or `None` when it could not run.
pub type Ps<'a> = &'a dyn Fn(&[&str]) -> Option<String>;

/// The real `ps`, the pinned binary core uses for session liveness.
#[must_use]
pub fn system_ps(args: &[&str]) -> Option<String> {
    let out = Command::new("/bin/ps").args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The claude CLI, as opposed to the desktop app or a helper that never ends.
fn is_claude_cli(command: &str) -> bool {
    let program_matches = command.split_whitespace().next().is_some_and(|program| {
        let name = program.rsplit('/').next().unwrap_or(program);
        name == "claude" || name == "claude.js"
    });
    // Node's `(^|/)claude(\.js)?(\s|$)` also finds `node /x/claude.js ...`.
    let script_matches = command
        .split_whitespace()
        .any(|word| word.ends_with("/claude") || word.ends_with("/claude.js"));
    !command.contains("Claude.app")
        && (program_matches || script_matches)
        && NOT_A_SESSION.iter().all(|marker| !command.contains(marker))
}

/// Every claude CLI process of this user: `(pid, command)`.
fn claude_processes(ps: Ps<'_>) -> Option<Vec<(u32, String)>> {
    let out = ps(&["-axo", "pid=,command="])?;
    Some(
        out.lines()
            .filter_map(|line| {
                let (pid, command) = line.trim().split_once(' ')?;
                Some((pid.parse::<u32>().ok()?, command.to_owned()))
            })
            .filter(|(_, command)| is_claude_cli(command))
            .collect(),
    )
}

/// The `CLAUDE_CONFIG_DIR` a process was started with: a path, `""` for none
/// (the default login), `None` when its environment cannot be read.
fn process_config_dir(pid: u32, known: &[String], ps: Ps<'_>) -> Option<String> {
    if cfg!(target_os = "linux") {
        let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let text = String::from_utf8_lossy(&raw);
        return Some(
            text.split('\0')
                .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
                .unwrap_or_default()
                .to_owned(),
        );
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = ps(&["-wwE", "-o", "command=", "-p", &pid.to_string()])?;
    let out = out.trim();
    if out.is_empty() {
        return None;
    }
    let marker = " CLAUDE_CONFIG_DIR=";
    let Some(at) = out.find(marker) else {
        return Some(String::new());
    };
    let rest = out.get(at + marker.len()..).unwrap_or_default();
    let mut dirs: Vec<&String> = known.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    let exact = dirs.into_iter().find(|dir| {
        rest == dir.as_str()
            || rest
                .strip_prefix(dir.as_str())
                .is_some_and(|r| r.starts_with(' '))
    });
    Some(exact.map_or_else(
        || rest.split(' ').next().unwrap_or_default().to_owned(),
        String::clone,
    ))
}

/// The profiles with a session that refreshes their login itself, or `None`
/// when that could not be established. `profiles` are `(name, config dir)`.
#[must_use]
pub fn busy_profiles(
    home: &Home,
    profiles: &[(String, String)],
    ps: Ps<'_>,
) -> Option<BTreeSet<String>> {
    let records = sessions::read_sessions(home);
    let alive = sessions::running(&records);
    let ours: Vec<&sessions::SessionRecord> = records
        .iter()
        .zip(alive)
        .filter_map(|(record, alive)| alive.then_some(record))
        .collect();
    let mut busy: BTreeSet<String> = ours
        .iter()
        .filter(|r| !r.routed && r.profile != "claude")
        .map(|r| r.profile.clone())
        .collect();
    let mine: BTreeSet<u32> = ours
        .iter()
        .map(|r| r.pid)
        .chain([std::process::id()])
        .collect();
    let known: Vec<String> = profiles.iter().map(|(_, dir)| dir.clone()).collect();
    for (pid, _) in claude_processes(ps)?
        .into_iter()
        .filter(|(pid, _)| !mine.contains(pid))
    {
        let Some(dir) = process_config_dir(pid, &known, ps) else {
            continue;
        };
        if let Some((name, _)) = profiles.iter().find(|(_, d)| *d == dir) {
            busy.insert(name.clone());
        }
    }
    Some(busy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_the_claude_cli_from_everything_else() {
        assert!(is_claude_cli("/usr/local/bin/claude --resume"));
        assert!(is_claude_cli("claude"));
        assert!(is_claude_cli(
            "node /x/node_modules/@anthropic-ai/claude-code/claude.js -p hi"
        ));
        assert!(!is_claude_cli(
            "/Applications/Claude.app/Contents/MacOS/Claude"
        ));
        assert!(!is_claude_cli("/usr/local/bin/claude mcp serve"));
        assert!(!is_claude_cli("/usr/local/bin/claude --chrome-native-host"));
        assert!(!is_claude_cli("/usr/bin/vim claude-notes.md"));
        assert!(!is_claude_cli("/usr/local/bin/claude auth login"));
    }

    #[test]
    fn lists_only_claude_processes() {
        let ps = |_: &[&str]| {
            Some(
                "  101 /usr/bin/vim a\n  102 claude -p x\n junk\n 103 /Applications/Claude.app/x\n"
                    .to_owned(),
            )
        };
        assert_eq!(
            claude_processes(&ps),
            Some(vec![(102, "claude -p x".to_owned())])
        );
    }

    #[test]
    fn a_ps_that_cannot_run_leaves_the_answer_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let no_ps = |_: &[&str]| None;
        assert_eq!(busy_profiles(&home, &[], &no_ps), None);
        let none = |_: &[&str]| Some(String::new());
        assert_eq!(busy_profiles(&home, &[], &none), Some(BTreeSet::new()));
    }

    #[test]
    fn a_live_unrouted_session_makes_its_profile_busy_and_a_routed_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let me = std::process::id();
        for (id, profile, routed) in [
            ("a", "work", false),
            ("b", "play", true),
            ("c", "claude", false),
        ] {
            sessions::SessionRecord {
                id: id.into(),
                host: "h".into(),
                started_at_ms: 1,
                profile: profile.into(),
                account: None,
                account_key: None,
                config_dir: String::new(),
                cwd: String::new(),
                routed,
                pid: me,
                start_token: None,
            }
            .write(&home)
            .unwrap();
        }
        let none = |_: &[&str]| Some(String::new());
        let busy = busy_profiles(&home, &[], &none).unwrap();
        assert_eq!(busy.into_iter().collect::<Vec<_>>(), ["work"]);
    }
}
