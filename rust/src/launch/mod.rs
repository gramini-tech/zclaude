//! Starting Claude Code for a profile: `cdeck [profile] [claude args...]`,
//! `exec` (what the shims run), `setup shims`, the launch table and the shims
//! and the editors' process wrapper (Node's cli.js launch path, launch-build,
//! launch-table, claude.js, global.js). On Windows the shims are this binary
//! under other names, which only forward to it ([`forward_as_shim`]).
//!
//! Local only, by design: launching Claude Code, and installing or removing the
//! shims (they must work while the daemon is down). The shims are also served
//! on the API (`setup/shims`) for the console and the extension.

use crate::model::api::{Call, Ctx, Reply};
use crate::model::cli::{CliError, Outcome, Parsed};
use crate::model::env::Env;

mod auto;
pub mod claude_bin;
mod conflicts;
pub(crate) mod editors;
pub mod envs;
mod exec;
mod layered;
mod modes;
mod on;
mod prepare;
pub(crate) mod profiles;
mod prompt;
mod relay;
mod route;
mod run;
mod setup;
pub(crate) mod shims;
mod start;
mod table;
mod table_build;
#[cfg(test)]
#[cfg(unix)]
mod test_support;

pub use envs::{Vars, env_of, process_vars};
pub use route::{AGENT, SESSION, WHY, ensure_router};
pub use run::exit_code;
#[cfg(windows)]
pub use shims::{Shim, forward_as_shim, started_as_shim};

/// The environment a profile's Claude Code runs with: `base` plus the profile's
/// `extra` lines, the config directory last. The one home of that environment;
/// `account shell` and `account env` take it from here.
#[must_use]
pub fn profile_env(base: &Vars, config_dir: &str, extra: &crate::model::pairs::Pairs) -> Vars {
    crate::providers::anthropic::build_profile_env(base, config_dir, extra)
}

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    setup::api(ctx, call)
}

/// The `cdeck` commands this area owns: launch, exec and `setup shims`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "launch" => start::cmd_launch(parsed, env),
        "exec" => exec::cmd_exec(parsed, env),
        "setup" if parsed.arg(0) == Some("shims") => setup::command(parsed, env),
        other => Err(CliError::internal(format!(
            "`cdeck {other}` is not a launch command"
        ))),
    }
}
