//! The daemon's operating-system side and everything that keeps zclaude
//! running on a machine: the OS services (launchd, systemd) for the daemon,
//! sync and keys, the `router` command group that switches and reads routing,
//! `setup` for the services and the renewal schedule, and login renewal.
//!
//! Ported from Node's os-service.js, daemon.js, router/service.js,
//! router-commands.js, router/catalogue.js, renew/ and renew-commands.js.

mod api;
mod busy;
mod defs;
mod keychain;
mod lineage;
mod manager;
mod models;
mod names;
mod renew;
mod renew_state;
mod router_cmd;
mod router_log;
mod routing;
mod schedule;
mod setup;
mod setup_cmd;
pub mod system;
mod text;
mod view;

use crate::model::cli::{CliError, Outcome, Parsed};
use crate::model::env::Env;

pub use api::api;
pub use defs::{Def, KEYS, ROUTER, SERVICES, SYNC};
pub use manager::{Installed, Refresh};
pub use renew::renew_now;
pub use system::{ensure_daemon, install, refresh_services, remove_all};

/// The `zclaude` commands this area owns: `router ...` and `setup services|renewal`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "router" => router_cmd::run(parsed, env),
        "setup" => setup_cmd::run(parsed, env),
        other => Err(CliError::internal(format!(
            "`zclaude {other}` is not a service command"
        ))),
    }
}

#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod manager_tests;
#[cfg(test)]
mod renew_tests;
#[cfg(test)]
mod testkit;
