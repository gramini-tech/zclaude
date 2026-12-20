//! zclaude itself: version, help, the run log's reader, doctor, info, self update from
//! GitHub releases, install and uninstall, and the editor item (Node's self-commands,
//! update, help and vscode-commands; the run log's writer is `zclaude_core::logger`).

mod claude;
mod commands;
mod daemon;
mod doctor;
mod editor;
mod help;
mod install;
mod layout;
mod logger_view;
mod ops;
mod proc;
mod release;
mod routes;
mod update;

#[cfg(test)]
mod flow_tests;

use zclaude_core::api::{Call, Ctx, Reply};
use zclaude_core::cli::{Outcome, Parsed};
use zclaude_core::env::Env;

/// The version this binary reports: the zclaude version.
pub const VERSION: &str = ops::VERSION;

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    routes::api(ctx, call)
}

/// The `zclaude` commands this area owns.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    commands::command(parsed, env)
}
