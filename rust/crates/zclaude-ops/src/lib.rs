//! Day-to-day state: use, pin, mode, off and on, usage, sessions and the router's commands (Node's session-commands, mode-commands, kill-switch, usage/, router-commands).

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
