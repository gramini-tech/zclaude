//! The machine's service manager for one cdeck home: the pieces a
//! [`Manager`] borrows, built from the home and the environment, and the
//! operations the other areas call (install a service, remove them all,
//! make sure the daemon answers).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::model::api::Client;
use crate::model::env::Env;
use crate::model::paths::Home;

use crate::model::runner::{Run, SystemRun};
use crate::service::defs::{self, Def};
use crate::service::manager::{Installed, Manager, Platform};
use crate::service::names::Place;

/// Owns what a [`Manager`] borrows.
pub struct Parts {
    place: Place,
    log_dir: PathBuf,
    binary: PathBuf,
    uid: u32,
    pin: Vec<(String, String)>,
}

#[cfg(unix)]
fn current_uid() -> u32 {
    nix::unistd::Uid::current().as_raw()
}

#[cfg(not(unix))]
fn current_uid() -> u32 {
    0
}

impl Parts {
    /// The services of this home run `<home>/bin/cdeck` (`cdeck.exe` on Windows), the installed binary.
    #[must_use]
    pub fn new(home: &Home, env: &Env) -> Self {
        let place = Place::from_env(home, env);
        Self {
            pin: place.pinned_env(),
            place,
            log_dir: home.root().join("logs"),
            binary: crate::admin::layout::managed_binary(home),
            uid: current_uid(),
        }
    }

    #[must_use]
    pub fn manager<'a>(&'a self, run: &'a dyn Run) -> Manager<'a> {
        Manager {
            place: &self.place,
            run,
            platform: Platform::current(),
            uid: self.uid,
            log_dir: self.log_dir.clone(),
            binary: self.binary.clone(),
            retry: Duration::from_millis(250),
            pin: self.pin.clone(),
        }
    }

    #[must_use]
    pub fn binary(&self) -> &std::path::Path {
        &self.binary
    }
}

/// What keeps every service from being installed, in words: they run the installed program.
#[must_use]
pub fn missing(home: &Home, env: &Env) -> Option<String> {
    let parts = Parts::new(home, env);
    let binary = parts.binary();
    (!binary.is_file()).then(|| {
        format!(
            "the cdeck binary is not installed at {}; run `cdeck self install` first",
            binary.display()
        )
    })
}

/// Install one service and start it (the daemon's own service is installed from the command line, never from the daemon).
#[must_use]
pub fn install(home: &Home, env: &Env, def: &Def) -> Installed {
    if let Some(detail) = missing(home, env) {
        return Installed {
            installed: false,
            mechanism: "none",
            path: None,
            detail: Some(detail),
            unchanged: false,
        };
    }
    Parts::new(home, env).manager(&SystemRun).install(def)
}

/// Make sure the daemon answers: install its service (idempotent: a loaded
/// one is only started) and wait up to `wait` for it. Whether it answers.
#[must_use]
pub fn ensure_daemon(home: &Home, env: &Env, wait: Duration) -> bool {
    if Client::connect(home).is_ok() {
        return true;
    }
    let installed = install(home, env, &defs::ROUTER);
    if !installed.installed {
        tracing::warn!(detail = ?installed.detail, "the daemon's service did not start");
        return false;
    }
    answers_within(home, wait)
}

/// Whether the daemon answers before `wait` is over.
#[must_use]
pub fn answers_within(home: &Home, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if Client::connect(home).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// What became of a request to restart the daemon onto the binary now on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// No daemon runs: the next start uses the new binary.
    NotRunning,
    /// The daemon's service was restarted (launchd kickstart, systemd try-restart).
    Restarted,
    /// A daemon runs but not under its service (`cdeck router serve` by hand): restart it there.
    NotAService,
}

/// What became of bringing the running services onto the binary now on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterUpdate {
    pub daemon: Restart,
    /// The other services that were running and restarted, by name.
    pub services: Vec<&'static str>,
}

/// Restart every running service onto the binary now on disk (after `self update`): the
/// daemon last, since it may be the caller and launchd or systemd brings it back either way.
#[must_use]
pub fn restart_after_update(home: &Home, env: &Env) -> AfterUpdate {
    restart(home, env, true)
}

fn restart(home: &Home, env: &Env, every_service: bool) -> AfterUpdate {
    let parts = Parts::new(home, env);
    restart_with(
        &parts.manager(&SystemRun),
        Client::connect(home).is_ok(),
        every_service,
    )
}

/// [`restart`] through one manager; a scripted one in tests.
fn restart_with(manager: &Manager<'_>, daemon_listening: bool, every_service: bool) -> AfterUpdate {
    let services = if every_service {
        defs::EVERY
            .iter()
            .filter(|def| def.name != defs::ROUTER.name)
            .filter(|def| manager.restart(def))
            .map(|def| def.name)
            .collect()
    } else {
        Vec::new()
    };
    let daemon = if !daemon_listening {
        Restart::NotRunning
    } else if manager.restart(&defs::ROUTER) {
        Restart::Restarted
    } else {
        Restart::NotAService
    };
    AfterUpdate { daemon, services }
}

/// Whether the daemon runs under its service, so a restart through the service manager reaches
/// it; one started by hand (`cdeck router serve`) does not.
#[must_use]
pub fn daemon_runs_as_service(home: &Home, env: &Env) -> bool {
    let parts = Parts::new(home, env);
    parts.manager(&SystemRun).running(&defs::ROUTER)
}

/// Long enough for a reply to leave before the daemon restarts under it.
const RESTART_DELAY: Duration = Duration::from_millis(1500);

/// Restart the daemon a moment from now (`POST setup/restart`), in a thread of its own: the daemon may be the caller,
/// and the reply being written goes first.
pub fn restart_daemon_soon(home: &Home, env: &Env) {
    soon(home, env, false);
}

/// [`restart_after_update`] a moment from now, as [`restart_daemon_soon`] does.
pub fn restart_after_update_soon(home: &Home, env: &Env) {
    soon(home, env, true);
}

fn soon(home: &Home, env: &Env, every_service: bool) {
    let (home, env) = (home.clone(), env.clone());
    std::thread::spawn(move || {
        std::thread::sleep(RESTART_DELAY);
        let _ = restart(&home, &env, every_service);
    });
}

/// What taking every service off a machine did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Removal {
    /// The services that were on the machine and are gone.
    pub removed: Vec<String>,
    /// What is still there afterwards (a file that could not be deleted).
    pub remaining: Vec<String>,
}

/// Take every service off the machine (`self uninstall`), through
/// `run`. A machine with none gets an empty answer.
#[must_use]
pub fn remove_all(home: &Home, env: &Env, run: &dyn Run) -> Removal {
    let parts = Parts::new(home, env);
    let manager = parts.manager(run);
    let mut removal = Removal::default();
    for def in defs::EVERY {
        if manager.uninstall(def) {
            removal.removed.push(def.name.to_owned());
        }
        if manager.installed(def) {
            removal.remaining.push(def.name.to_owned());
        }
    }
    removal.removed.extend(remove_past(&manager));
    // Asked only where a phone was set up: Tailscale is not this program's.
    if crate::phone::devices::Devices::of(home).front().is_some()
        && super::phone::take_back(run).is_some()
    {
        removal.removed.push("phone".to_owned());
    }
    removal
}

/// Take off what earlier versions ran beside the daemon; what was there, by name.
fn remove_past(manager: &Manager<'_>) -> Vec<String> {
    let services = defs::PAST.iter().filter(|def| manager.uninstall(def));
    let mut gone: Vec<_> = services.map(|def| def.name.to_owned()).collect();
    if !manager.remove_schedule(&defs::PAST_RENEWAL).is_empty() {
        gone.push("renewal".to_owned());
    }
    gone
}

/// [`remove_past`] on this machine, by the daemon when it starts.
pub fn retire(home: &Home, env: &Env) {
    let parts = Parts::new(home, env);
    let gone = remove_past(&parts.manager(&SystemRun));
    if !gone.is_empty() {
        tracing::info!(services = gone.join(", "), "the daemon does their work now");
    }
}

/// Stop the daemon of this home when one still runs (a service's own stop has landed by now; one
/// started by hand has not). Whether a daemon was stopped.
#[cfg(unix)]
#[must_use]
pub fn stop_daemon(home: &Home) -> bool {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    use crate::model::router_state::{RouterState, pid_alive};
    let Some(state) = RouterState::read(home) else {
        return false;
    };
    let Ok(pid) = i32::try_from(state.pid) else {
        return false;
    };
    if kill(Pid::from_raw(pid), Signal::SIGTERM).is_err() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && pid_alive(state.pid) {
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[cfg(not(unix))]
#[must_use]
pub fn stop_daemon(_home: &Home) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::manager::fake::Fake;

    /// The manager of a scratch home on `platform`, answering through `fake`.
    fn scratch_manager<'a>(
        place: &'a crate::service::names::Place,
        fake: &'a Fake,
        platform: Platform,
    ) -> Manager<'a> {
        Manager {
            place,
            run: fake,
            platform,
            uid: 501,
            log_dir: PathBuf::from("/tmp/zc-release-lane/logs"),
            binary: PathBuf::from("/tmp/zc-release-lane/bin/cdeck"),
            retry: Duration::ZERO,
            pin: Vec::new(),
        }
    }

    fn place(root: &std::path::Path) -> crate::service::names::Place {
        crate::service::names::Place::new(root.join("home"), "/Users/u", root, None)
    }

    #[cfg(unix)]
    #[test]
    fn an_update_restarts_the_daemon_that_runs() {
        let fake = Fake::default();
        let place = place(std::path::Path::new("/tmp/zc-release-lane"));
        let manager = scratch_manager(&place, &fake, Platform::Darwin);
        fake.answer(&["launchctl print"], Fake::ok("state = running"));
        assert_eq!(
            restart_with(&manager, true, true).daemon,
            Restart::Restarted
        );
        let label = place.label("dev.cdeck.router");
        let kick = format!("launchctl kickstart -k gui/501/{label}");
        assert!(fake.log().contains(&kick), "{:?}", fake.log());
        let before = fake.log().len();
        let after = restart_with(&manager, false, true);
        assert_eq!(after.daemon, Restart::NotRunning);
        let calls = fake.log()[before..].to_vec();
        assert!(
            !calls.iter().any(|call| call.contains("kickstart")),
            "{calls:?}"
        );
    }

    #[test]
    fn what_ran_beside_the_daemon_is_taken_off_once() {
        let root = tempfile::tempdir().unwrap();
        let (fake, place) = (Fake::default(), place(root.path()));
        let manager = scratch_manager(&place, &fake, Platform::Darwin);
        let old = [
            "dev.cdeck.sync",
            "dev.cdeck.keys",
            "dev.cdeck.renew",
            "dev.cdeck.router",
        ];
        for label in old {
            let plist = place.agent_path(label);
            std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
            std::fs::write(plist, "x").unwrap();
        }
        assert_eq!(remove_past(&manager), ["sync", "keys", "renewal"]);
        let is_there = |label: &&str| place.agent_path(label).exists();
        assert_eq!(
            old.iter().filter(|l| is_there(l)).collect::<Vec<_>>(),
            [&"dev.cdeck.router"]
        );
        assert_eq!(remove_past(&manager).len(), 0);
    }

    #[test]
    fn the_daemon_runs_as_a_service_when_the_manager_has_its_job_running() {
        let fake = Fake::default();
        let place = crate::service::names::Place::new(
            "/tmp/zc-release-lane/home",
            "/Users/u",
            "/tmp/zc-release-lane",
            None,
        );
        let manager = scratch_manager(&place, &fake, Platform::Darwin);
        fake.answer(&["launchctl print"], Fake::ok("state = not running"));
        assert!(!manager.running(&defs::ROUTER));
        fake.answer(&["launchctl print"], Fake::ok("state = running"));
        assert!(manager.running(&defs::ROUTER));
        let windows = scratch_manager(&place, &fake, Platform::Windows);
        fake.answer(
            &["schtasks /query /tn"],
            Fake::ok("\"cdeck-router\",\"Ready\""),
        );
        assert!(!windows.running(&defs::ROUTER));
        fake.answer(
            &["schtasks /query /tn"],
            Fake::ok("\"cdeck-router\",\"Running\""),
        );
        assert!(windows.running(&defs::ROUTER));
    }
}
