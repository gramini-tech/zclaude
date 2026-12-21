//! The daemon keeps every sharing profile in step with the global Claude Code
//! setup (owner, 20 Dec 2026: one global settings and history, private only by
//! choice, very low latency). It watches `~/.claude`, every profile's config
//! directory and the registry; a change anywhere reconciles every profile at
//! once: a setting changed inside a profile is folded into the global file and
//! pushed to every other profile, a global change is pushed to all of them, and
//! a link an atomic write replaced is put back. Each profile's check is a few
//! `stat`s; only a profile that is out of step is planned and applied, under the
//! credentials lock with a compare-and-swap (accounts' `settings_sync`, `share`).
//! The vault is never touched here: the sync job carries the global files to
//! other machines.
//!
//! The same watcher wakes the router's ranker (owner, 20 Dec 2026: re-rank on
//! events, never on a poll) when a file the ranking reads changes: the registry,
//! router.json, usage.json, renew.json, the off marker, sessions/, and any login
//! profile's `.credentials.json` or `.claude.json`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Provider, Registry};

/// Events closer together than this are one change (an editor's save is several).
const SETTLE: Duration = Duration::from_millis(150);
/// A new watch (`FSEvents` restarts its stream on every watch call) misses what happens in
/// its first moments (measured under 100 ms); the pass after a watch waits this long, so
/// it reads whatever changed inside the gap.
pub const RESTART: Duration = Duration::from_millis(200);
/// A fold-back changes the global file, which the next pass pushes; three passes settle any burst.
const PASSES: usize = 3;

/// One sharing profile's files.
struct Member {
    name: String,
    zai: bool,
    config_dir: String,
    share: (bool, bool),
    settings: crate::accounts::settings_sync::Paths,
}

/// The profiles that share anything, read from the registry now.
fn members(home: &Home, global_dir: &str) -> Vec<Member> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let (registry, _) = Registry::read(&home.registry(), &cwd);
    registry
        .profiles
        .iter()
        .filter_map(|profile| {
            let Kind::Login { provider, dir, .. } = &profile.kind else {
                return None;
            };
            let share = profile.share().unwrap_or((true, true));
            if !share.0 && !share.1 {
                return None;
            }
            let root = Path::new(dir)
                .parent()
                .map_or_else(|| dir.clone(), |r| r.to_string_lossy().into_owned());
            Some(Member {
                name: profile.name.clone(),
                zai: *provider == Provider::Zai,
                config_dir: dir.clone(),
                share,
                settings: crate::accounts::settings_sync::Paths::new(global_dir, &root, dir),
            })
        })
        .collect()
}

/// Bring every sharing profile in step; whether anything was changed (another pass may be due).
fn reconcile(home: &Home, global_dir: &str) -> bool {
    let mut changed = false;
    for member in members(home, global_dir) {
        if !crate::accounts::share::links_current(global_dir, &member.config_dir, member.share) {
            match crate::accounts::share::plan_links(global_dir, &member.config_dir, member.share)
                .and_then(|plan| {
                    crate::accounts::share::apply_links(&plan, crate::model::time::now_ms())
                }) {
                Ok(applied) => {
                    changed = true;
                    tracing::info!(target: "profile", "links put back; name = {}, linked = {:?}, adopted = {:?}", member.name, applied.linked, applied.adopted);
                }
                Err(error) => {
                    tracing::warn!(target: "profile", "links not repaired; name = {}, error = {error}", member.name);
                }
            }
        }
        if member.share.0 {
            match crate::accounts::settings_sync::sync_settings(
                &member.settings,
                member.zai,
                &home.credentials_lock(),
            ) {
                Ok(done) if done.pushed || !done.folded.is_empty() || done.relinked => {
                    changed = true;
                    tracing::info!(target: "profile", "settings in step; name = {}, folded = {:?}, pushed = {}", member.name, done.folded, done.pushed);
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(target: "profile", "settings not synced; name = {}, error = {error}", member.name);
                }
            }
        }
    }
    changed
}

/// Reconcile until nothing moves (bounded).
fn settle(home: &Home, global_dir: &str) {
    for _ in 0..PASSES {
        if !reconcile(home, global_dir) {
            return;
        }
    }
}

/// Files in zclaude's home whose change wakes the ranker: its inputs, and the state files the
/// pages show (announced on `api/events` when written outside the API).
const RANKING_FILES: [&str; 7] = [
    "profiles.json",
    "router.json",
    // The routing mode, the subagent map and the masters' tie-break.
    "roles.json",
    "usage.json",
    "renew.json",
    "off",
    // Not a ranking input: the account choice, announced as a state change (`kind: files`).
    "accounts.json",
];
/// A login's files whose change moves the ranking (signed in, out, or to another account).
const LOGIN_FILES: [&str; 2] = [".credentials.json", ".claude.json"];

/// The directories the watcher follows, as the platform reports event paths (resolved links).
struct Followed {
    root: PathBuf,
    global: PathBuf,
    sessions: PathBuf,
    /// Every login profile's config directory (a private profile's login moves the ranking too).
    logins: Vec<PathBuf>,
    /// The config directories of the profiles that share settings or links.
    sharing: Vec<PathBuf>,
}

/// What one file event touches.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Touched {
    registry: bool,
    settings: bool,
    ranking: bool,
}

impl std::ops::BitOrAssign for Touched {
    fn bitor_assign(&mut self, other: Self) {
        self.registry |= other.registry;
        self.settings |= other.settings;
        self.ranking |= other.ranking;
    }
}

fn resolved(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned())
}

impl Followed {
    fn read(home: &Home, global_dir: &str) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let (registry, _) = Registry::read(&home.registry(), &cwd);
        let logins = registry
            .profiles
            .iter()
            .filter_map(|p| match &p.kind {
                Kind::Login { dir, .. } => Some(resolved(Path::new(dir))),
                Kind::Local { .. } => None,
            })
            .collect();
        Self {
            root: resolved(home.root()),
            global: resolved(Path::new(global_dir)),
            sessions: resolved(&home.sessions()),
            logins,
            sharing: members(home, global_dir)
                .into_iter()
                .map(|m| resolved(Path::new(&m.config_dir)))
                .collect(),
        }
    }

    fn dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![
            self.global.clone(),
            self.root.clone(),
            self.sessions.clone(),
        ];
        dirs.extend(self.logins.iter().cloned());
        dirs.extend(self.sharing.iter().cloned());
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// What a changed path means: the registry, a shared setting or link, the ranking's inputs.
    fn touched(&self, path: &Path) -> Touched {
        let parent = path.parent().unwrap_or(path);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let registry = parent == self.root && name == "profiles.json";
        Touched {
            registry,
            settings: registry || parent == self.global || self.sharing.iter().any(|d| d == parent),
            ranking: (parent == self.root && RANKING_FILES.contains(&name))
                || parent == self.sessions
                || path == self.sessions
                || (LOGIN_FILES.contains(&name) && self.logins.iter().any(|d| d == parent)),
        }
    }
}

/// Watch every followed directory (not recursively: shared items are links, and
/// transcripts under a profile never wake anything); the ones that could be watched.
fn watch_all(watcher: &mut RecommendedWatcher, followed: &Followed) -> Vec<PathBuf> {
    let mut dirs = followed.dirs();
    dirs.retain(|dir| watcher.watch(dir, RecursiveMode::NonRecursive).is_ok());
    dirs
}

fn touched_by(followed: &Followed, event: &notify::Result<notify::Event>) -> Touched {
    let mut touched = Touched::default();
    if let Ok(event) = event {
        for path in &event.paths {
            touched |= followed.touched(path);
        }
    }
    touched
}

/// Follow file events until the channel closes: settle, then wait for the next burst.
fn run(
    home: &Home,
    global_dir: &str,
    events: &Receiver<notify::Result<notify::Event>>,
    watcher: &mut RecommendedWatcher,
    on_ranking: &(dyn Fn() + Send),
) {
    let _ = std::fs::create_dir_all(home.sessions());
    let mut followed = Followed::read(home, global_dir);
    let mut watching = watch_all(watcher, &followed);
    std::thread::sleep(RESTART);
    settle(home, global_dir);
    on_ranking();
    loop {
        let Ok(first) = events.recv() else {
            return;
        };
        let mut touched = touched_by(&followed, &first);
        loop {
            match events.recv_timeout(SETTLE) {
                Ok(next) => touched |= touched_by(&followed, &next),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if touched.registry {
            for dir in &watching {
                let _ = watcher.unwatch(dir);
            }
            followed = Followed::read(home, global_dir);
            watching = watch_all(watcher, &followed);
            std::thread::sleep(RESTART);
        }
        if touched.settings {
            settle(home, global_dir);
        }
        if touched.ranking {
            on_ranking();
        }
    }
}

/// Start following on a thread of its own; `on_ranking` is called after every burst
/// that changed a file the ranking reads. `None` (logged) when the platform will not watch.
#[must_use]
pub fn start(
    home: Home,
    env: &Env,
    on_ranking: Box<dyn Fn() + Send>,
) -> Option<std::thread::JoinHandle<()>> {
    let global_dir = crate::accounts::paths::default_config_dir(&home, env);
    let (tx, events) = channel();
    let mut watcher = match notify::recommended_watcher(tx) {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::warn!(target: "profile", "profiles will follow the global settings only at launch: {error}");
            return None;
        }
    };
    Some(std::thread::spawn(move || {
        run(&home, &global_dir, &events, &mut watcher, &*on_ranking);
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, Home, String) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let global = dir.path().join(".claude");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::create_dir_all(home.root()).unwrap();
        (dir, home, global.to_string_lossy().into_owned())
    }

    fn register(home: &Home, names: &[&str]) {
        let profiles: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| {
                let dir = home.root().join("profiles").join(name).join("home");
                std::fs::create_dir_all(&dir).unwrap();
                (
                    (*name).to_owned(),
                    serde_json::json!({ "name": name, "provider": "anthropic", "dir": dir.to_string_lossy(), "share": { "config": true, "history": true } }),
                )
            })
            .collect();
        std::fs::write(
            home.registry(),
            serde_json::json!({ "version": 1, "profiles": profiles }).to_string(),
        )
        .unwrap();
    }

    fn settings_of(home: &Home, name: &str) -> serde_json::Value {
        let file = home
            .root()
            .join("profiles")
            .join(name)
            .join("home/settings.json");
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    #[test]
    fn a_change_inside_one_profile_reaches_the_global_file_and_every_other_profile() {
        let (_dir, home, global) = scratch();
        std::fs::write(
            Path::new(&global).join("settings.json"),
            r#"{"model":"opus"}"#,
        )
        .unwrap();
        register(&home, &["a", "b"]);
        settle(&home, &global);
        assert_eq!(settings_of(&home, "b")["model"], "opus");
        // Claude Code writes the copy by temp file and rename, as it does inside a session.
        let copy = home.root().join("profiles/a/home/settings.json");
        let mut changed = settings_of(&home, "a");
        changed["permissions"] = serde_json::json!({ "allow": ["Bash(ls)"] });
        std::fs::write(copy.with_extension("tmp"), changed.to_string()).unwrap();
        std::fs::rename(copy.with_extension("tmp"), &copy).unwrap();
        settle(&home, &global);
        let global_now: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(Path::new(&global).join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(global_now["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(
            settings_of(&home, "b")["permissions"]["allow"][0],
            "Bash(ls)"
        );
    }

    #[test]
    fn a_shared_item_replaced_by_a_real_directory_is_linked_again() {
        let (_dir, home, global) = scratch();
        std::fs::create_dir_all(Path::new(&global).join("agents")).unwrap();
        register(&home, &["a"]);
        settle(&home, &global);
        let item = home.root().join("profiles/a/home/agents");
        assert!(
            std::fs::symlink_metadata(&item)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_file(&item).unwrap();
        std::fs::create_dir_all(&item).unwrap();
        settle(&home, &global);
        assert!(
            std::fs::symlink_metadata(&item)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn the_ranking_wakes_on_its_inputs_and_nothing_else() {
        let (_dir, home, global) = scratch();
        register(&home, &["a"]);
        std::fs::create_dir_all(home.sessions()).unwrap();
        let followed = Followed::read(&home, &global);
        let root = resolved(home.root());
        let profile = resolved(&home.root().join("profiles/a/home"));
        let wakes = |path: PathBuf| followed.touched(&path).ranking;
        for file in RANKING_FILES {
            assert!(wakes(root.join(file)), "{file}");
        }
        assert!(wakes(resolved(&home.sessions()).join("4242.json")));
        assert!(wakes(profile.join(".claude.json")));
        assert!(wakes(profile.join(".credentials.json")));
        // Locks, the ledger, settings, transcripts and the global directory do not move it.
        assert!(!wakes(root.join("usage.json.lock")));
        assert!(!wakes(root.join("router/ledger.jsonl")));
        assert!(!wakes(profile.join("settings.json")));
        assert!(!wakes(profile.join("projects/x/1.jsonl")));
        assert!(!wakes(resolved(Path::new(&global)).join(".claude.json")));
        let registry = followed.touched(&root.join("profiles.json"));
        assert!(registry.registry && registry.settings && registry.ranking);
        assert!(followed.touched(&profile.join("settings.json")).settings);
        assert!(!followed.touched(&root.join("usage.json")).settings);
    }

    #[test]
    fn a_settled_machine_does_nothing_on_the_next_pass() {
        let (_dir, home, global) = scratch();
        std::fs::write(Path::new(&global).join("settings.json"), "{}").unwrap();
        register(&home, &["a", "b"]);
        settle(&home, &global);
        assert!(!reconcile(&home, &global));
    }
}
