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

use crate::harness::processes::{self, Ps};
use crate::model::paths::Home;
use crate::model::sessions;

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
    for pid in processes::sessions_in(&processes::listing(ps)?)
        .into_iter()
        .filter(|pid| !mine.contains(pid))
    {
        let Some(dir) = processes::config_dir(pid, &known, ps) else {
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

    #[cfg(unix)]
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

    /// A renewal under a session that somebody started by hand would spend the login it holds.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_session_started_by_hand_keeps_its_profile_busy_whatever_its_prompt_says() {
        let dir = tempfile::tempdir().unwrap();
        let ps = |args: &[&str]| {
            let command = "claude -p explain the auth flow and the mcp server";
            Some(if args.contains(&"-wwE") {
                format!("{command} HOME=/h CLAUDE_CONFIG_DIR=/p/work TERM=x")
            } else {
                format!("  77 {command}\n")
            })
        };
        let profiles = [("work".to_owned(), "/p/work".to_owned())];
        let busy = busy_profiles(&Home::at(dir.path()), &profiles, &ps).unwrap();
        assert_eq!(busy.into_iter().collect::<Vec<_>>(), ["work"]);
    }
}
