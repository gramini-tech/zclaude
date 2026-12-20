//! zclaude itself: version, help, the run log, doctor, info, self update from GitHub releases, install and uninstall, and the editor item (Node's self-commands, update, logger, help, vscode-commands).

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
