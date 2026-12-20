//! Asking the running daemon to restart onto a new binary.
//!
//! STUB: the service lane owns this (`zclaude_service::restart_daemon`, which
//! drains live streams and restarts through launchd or systemd). Until that
//! function exists this only reports whether a daemon is running, and never
//! kills one: a daemon that is not under a service would not come back.

use zclaude_core::paths::Home;
use zclaude_core::router_state::{RouterState, pid_alive};

/// What became of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// No daemon is running; the next start uses the new binary.
    NotRunning,
    /// A daemon runs and keeps the old binary until it is restarted.
    Pending,
}

#[must_use]
pub fn restart_daemon(home: &Home) -> Restart {
    match RouterState::read(home).filter(|s| pid_alive(s.pid)) {
        None => Restart::NotRunning,
        Some(_) => Restart::Pending,
    }
}
