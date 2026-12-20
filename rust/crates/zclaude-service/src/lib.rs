//! What zclaude puts on the machine and zclaude itself: the OS services (launchd, systemd), login renewal, the setup group and the self group (Node's os-service, daemon, router/service, renew/, renew-commands, vscode-commands, self-commands, update, logger).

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
