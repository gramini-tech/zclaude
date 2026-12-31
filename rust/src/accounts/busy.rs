//! Which profiles have a Claude Code session running that goes by a login of its own.
//!
//! Not knowing is never "none": a session list that could not be read is `None`, and every
//! profile counts as busy then.
//!
//! A routed session is left out, and only a routed one: it asks for models with the router's login,
//! and Claude Code refreshes only one that has ended, after reading the store again. Measured from
//! 22 to 24 Dec 2026 with five routed sessions open: 48 renewals, and no session refreshed a login
//! itself.

use std::cell::OnceCell;
use std::collections::BTreeSet;

use crate::harness::processes::{self, Ps};
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::sessions;

/// Whether a session uses a profile's own login, looked up at the first question only.
pub fn asked<'a>(home: &'a Home, registry: &'a Registry) -> impl Fn(&str) -> bool + 'a {
    let found = OnceCell::new();
    move |name| {
        let busy = found.get_or_init(|| {
            let folders = registry.profiles.iter();
            let folders = folders.filter_map(|p| Some((p.name.clone(), p.dir()?.to_owned())));
            busy_profiles(home, &folders.collect::<Vec<_>>(), &processes::system_ps)
        });
        busy.as_ref().is_none_or(|busy| busy.contains(name))
    }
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
    let own = ours.iter().filter(|r| !r.routed && r.profile != "claude");
    let own = own.map(|r| r.profile.clone());
    Some(own.chain(beside(&ours, profiles, ps)?).collect())
}

/// The profiles of the sessions that cdeck did not start.
fn beside(
    ours: &[&sessions::SessionRecord],
    profiles: &[(String, String)],
    ps: Ps<'_>,
) -> Option<Vec<String>> {
    let is_ours = |pid| pid == std::process::id() || ours.iter().any(|r| r.pid == pid);
    let dirs: Vec<String> = profiles.iter().map(|(_, dir)| dir.clone()).collect();
    let all = processes::sessions_in(&processes::listing(ps)?);
    let others = all.into_iter().filter(|pid| !is_ours(*pid));
    let used = others.filter_map(|pid| processes::config_dir(pid, &dirs, ps));
    let named = used.filter_map(|used| profiles.iter().find(|(_, dir)| *dir == used));
    Some(named.map(|(name, _)| name.clone()).collect())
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
