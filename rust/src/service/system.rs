//! The machine's service manager for one zclaude home: the pieces a
//! [`Manager`] borrows, built from the home and the environment, and the
//! operations the other areas call (install a service, refresh all of them
//! after an update, make sure the daemon answers).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::model::api::Client;
use crate::model::env::Env;
use crate::model::paths::Home;

use crate::service::defs::{self, Def};
use crate::service::manager::{Installed, Manager, Platform, Refresh, Run, SystemRun};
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
    /// The services of this home run `<home>/bin/zclaude` (`zclaude.exe` on Windows), the installed binary.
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

/// Install one service and start it (the daemon's own service is installed from the command line, never from the daemon).
#[must_use]
pub fn install(home: &Home, env: &Env, def: &Def) -> Installed {
    let parts = Parts::new(home, env);
    if !parts.binary().is_file() {
        return Installed {
            installed: false,
            mechanism: "none",
            path: None,
            detail: Some(format!(
                "the zclaude binary is not installed at {}; run `zclaude self install` first",
                parts.binary().display()
            )),
            unchanged: false,
        };
    }
    parts.manager(&SystemRun).install(def)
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
    /// A daemon runs but not under its service (`zclaude router serve` by hand): restart it there.
    NotAService,
}

/// Restart the daemon so it runs the binary now on disk (after `self update`). The
/// daemon may be the caller: launchd or systemd brings it back either way.
#[must_use]
pub fn restart_daemon(home: &Home, env: &Env) -> Restart {
    if Client::connect(home).is_err() {
        return Restart::NotRunning;
    }
    if Parts::new(home, env)
        .manager(&SystemRun)
        .restart(&defs::ROUTER)
    {
        Restart::Restarted
    } else {
        Restart::NotAService
    }
}

/// After an install or update (`self services`): rewrite every service and the
/// renewal schedule that is on the machine but no longer what this
/// installation would write. Nothing not already installed is installed.
#[must_use]
pub fn refresh_services(home: &Home, env: &Env) -> Vec<(&'static str, Refresh, Option<String>)> {
    let parts = Parts::new(home, env);
    let manager = parts.manager(&SystemRun);
    let mut out: Vec<_> = defs::SERVICES
        .iter()
        .map(|def| {
            let (state, detail) = manager.refresh(def);
            (def.name, state, detail)
        })
        .collect();
    let (state, detail) = manager.refresh_renewal();
    out.push(("renewal", state, detail));
    out
}

/// Take every service and the renewal schedule off the machine (`self uninstall`); what was removed.
#[must_use]
pub fn remove_all(home: &Home, env: &Env) -> Vec<String> {
    let parts = Parts::new(home, env);
    let manager = parts.manager(&SystemRun);
    let mut removed: Vec<String> = defs::SERVICES
        .iter()
        .filter(|def| manager.uninstall(def))
        .map(|def| def.name.to_owned())
        .collect();
    removed.extend(manager.remove_renewal());
    removed
}
