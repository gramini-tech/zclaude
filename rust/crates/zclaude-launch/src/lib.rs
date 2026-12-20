//! Starting Claude Code for a profile: launch, exec, shell and env, the launch table, the shims and the editors' wrapper (Node's cli.js launch path, launch-build, launch-table, claude.js, global.js).

use zclaude_core::api::{Call, Ctx, Reply};
use zclaude_core::cli::{CliError, Outcome, Parsed};
use zclaude_core::env::Env;

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    let _ = (ctx, call);
    None
}

/// The `zclaude` commands this area owns.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let _ = env;
    Err(CliError::internal(format!(
        "`zclaude {}` is not built in Rust yet",
        parsed.command
    )))
}
