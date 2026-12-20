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

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Provider, Registry};

/// Events closer together than this are one change (an editor's save is several).
const SETTLE: Duration = Duration::from_millis(150);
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

/// What the watcher follows: the global directory, every sharing profile's config
/// directory (not recursively: the items are links), and zclaude's home for the registry.
fn watch_all(watcher: &mut RecommendedWatcher, home: &Home, global_dir: &str) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(global_dir), home.root().to_owned()];
    dirs.extend(
        members(home, global_dir)
            .into_iter()
            .map(|m| PathBuf::from(m.config_dir)),
    );
    dirs.retain(|dir| watcher.watch(dir, RecursiveMode::NonRecursive).is_ok());
    dirs
}

/// Follow file events until the channel closes: settle, then wait for the next burst.
fn run(
    home: &Home,
    global_dir: &str,
    events: &Receiver<notify::Result<notify::Event>>,
    watcher: &mut RecommendedWatcher,
) {
    let mut following = watch_all(watcher, home, global_dir);
    settle(home, global_dir);
    loop {
        let Ok(first) = events.recv() else {
            return;
        };
        let mut registry_changed =
            first.is_ok_and(|e| e.paths.iter().any(|p| *p == home.registry()));
        loop {
            match events.recv_timeout(SETTLE) {
                Ok(next) => {
                    registry_changed |=
                        next.is_ok_and(|e| e.paths.iter().any(|p| *p == home.registry()));
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if registry_changed {
            for dir in &following {
                let _ = watcher.unwatch(dir);
            }
            following = watch_all(watcher, home, global_dir);
        }
        settle(home, global_dir);
    }
}

/// Start following on a thread of its own; `None` (logged) when the platform will not watch.
#[must_use]
pub fn start(home: Home, env: &Env) -> Option<std::thread::JoinHandle<()>> {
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
        run(&home, &global_dir, &events, &mut watcher);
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
    fn a_settled_machine_does_nothing_on_the_next_pass() {
        let (_dir, home, global) = scratch();
        std::fs::write(Path::new(&global).join("settings.json"), "{}").unwrap();
        register(&home, &["a", "b"]);
        settle(&home, &global);
        assert!(!reconcile(&home, &global));
    }
}
