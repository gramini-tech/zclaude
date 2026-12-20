//! Starting Claude Code for a profile: `zclaude [profile] [claude args...]`,
//! `exec` (what the shims run), `setup shims`, the launch table and the shims
//! and the editors' process wrapper (Node's cli.js launch path, launch-build,
//! launch-table, claude.js, global.js).
//!
//! Local only, by design: launching Claude Code, and installing or removing the
//! shims (they must work while the daemon is down). The shims are also served
//! on the API (`setup/shims`) for the console and the extension.

use zclaude_core::api::{Call, Ctx, Reply};
use zclaude_core::cli::{CliError, Outcome, Parsed};
use zclaude_core::env::Env;

mod account_check;
mod auto;
mod claude_bin;
mod conflicts;
mod editors;
mod envs;
mod exec;
mod identity;
mod launch;
mod layered;
mod modes;
mod pairs;
mod prepare;
mod profiles;
mod prompt;
mod relay;
mod route;
mod run;
mod settings_sync;
mod setup;
mod share;
mod shims;
mod table;
mod table_build;
#[cfg(test)]
mod test_support;
mod zai_key;

pub use envs::{Vars, build_plain_env, build_profile_env, env_of, process_vars};
pub use pairs::Pairs;

/// The environment a profile's Claude Code runs with: `base` plus the profile's
/// `extra` lines, the config directory last. The one home of that environment;
/// `account shell` and `account env` take it from here.
#[must_use]
pub fn profile_env(base: &Vars, config_dir: &str, extra: &Pairs) -> Vars {
    build_profile_env(base, config_dir, extra)
}

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    setup::api(ctx, call)
}

/// The `zclaude` commands this area owns: launch, exec and `setup shims`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "launch" => launch::cmd_launch(parsed, env),
        "exec" => exec::cmd_exec(parsed, env),
        "setup" if parsed.arg(0) == Some("shims") => setup::command(parsed, env),
        other => Err(CliError::internal(format!(
            "`zclaude {other}` is not a launch command"
        ))),
    }
}
