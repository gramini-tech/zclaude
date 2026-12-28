//! The daemon's operating-system side and everything that keeps cdeck
//! running on a machine: the OS services (launchd, systemd) for the daemon,
//! sync and keys, the `router` command group that switches and reads routing,
//! `setup` for the services and the renewal schedule, and login renewal.
//!
//! Ported from Node's os-service.js, daemon.js, router/service.js,
//! router-commands.js, router/catalogue.js, renew/ and renew-commands.js.

mod api;
mod busy;
pub(crate) mod defs;
pub(crate) mod keychain;
pub(crate) mod lineage;
pub(crate) mod manager;
pub mod models;
pub(crate) mod names;
mod phone;
pub(crate) mod renew;
mod router_cmd;
mod router_log;
mod router_rows;
mod routing;
mod schedule;
pub(crate) mod setup;
mod setup_cmd;
pub mod system;
pub(crate) mod tailscale;
mod text;
mod wsl;

use crate::model::cli::{CliError, Outcome, Parsed};
use crate::model::env::Env;

pub use api::api;
pub use defs::{Def, KEYS, ROUTER, SERVICES, SYNC};
pub use manager::Installed;
pub use renew::{keep as keep_renewed, renew_now};
pub use system::{ensure_daemon, install, remove_all};

/// The `cdeck` commands this area owns: `router ...` and `setup services|renewal`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "router" => router_cmd::run(parsed, env),
        "setup" => setup_cmd::run(parsed, env),
        other => Err(CliError::internal(format!(
            "`cdeck {other}` is not a service command"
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
pub(crate) mod testkit;
