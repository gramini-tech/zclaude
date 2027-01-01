//! cdeck itself: version, help, the run log's reader, doctor, info, self update from
//! GitHub releases, install and uninstall, and the editor item (Node's self-commands,
//! update, help and vscode-commands; the run log's writer is `crate::model::logger`).

pub(crate) mod claude;
mod commands;
mod doctor;
pub(crate) mod editor;
mod help;
pub(crate) mod install;
pub(crate) mod layout;
mod logger_view;
mod ops;
pub mod programs;
pub(crate) mod release;
mod routes;
mod update;

#[cfg(test)]
mod flow_tests;

use crate::model::api::{Call, Ctx, Reply};
use crate::model::cli::{Outcome, Parsed};
use crate::model::env::Env;

/// The version this binary reports: the cdeck version.
pub const VERSION: &str = ops::VERSION;

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    routes::api(ctx, call)
}

/// The `cdeck` commands this area owns.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    commands::command(parsed, env)
}
