//! Day-to-day state: use, pin, mode, off and on, usage and sessions (Node's
//! account-commands, mode-commands, kill-switch, session-commands and usage/).
//! The daemon answers the calls ([`api`]); the commands parse, call and print
//! ([`command`]).

mod best;
mod choice;
mod commands;
mod live;
mod mode;
mod shims;
mod stats;
mod switch;
pub(crate) mod table;
pub(crate) mod text;
pub(crate) mod usage;
mod when;

use crate::model::api::{Call, Ctx, Reply};
use crate::model::cli::{Outcome, Parsed};
use crate::model::env::Env;
use serde_json::Value;

use choice::base_dir;
pub(crate) use commands::session_at;

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    let reply = match (call.method.as_str(), call.segments().as_slice()) {
        ("GET", ["best"]) => best::get(ctx, call),
        ("GET", ["use"]) => Ok(choice::state(ctx)),
        ("POST", ["use"]) => choice::set_active(ctx, call),
        ("POST", ["pin"]) => choice::pin(ctx, call),
        ("DELETE", ["pin"]) => choice::unpin(ctx, call),
        ("GET", ["mode"]) => Ok(mode::get(ctx.home)),
        ("PUT", ["mode"]) => mode::put(ctx, call),
        ("POST", ["off"]) => switch::off(ctx, call),
        ("POST", ["on"]) => switch::on(ctx),
        ("GET", ["stats"]) => stats::get(ctx.home, call),
        ("GET", ["usage"]) => Ok(usage::get(ctx, call)),
        ("GET", ["sessions"]) => Ok(sessions(ctx)),
        _ => return None,
    };
    Some(reply)
}

/// `GET sessions`: everything running, and the counts by profile and by account.
fn sessions(ctx: &Ctx<'_>) -> Value {
    let mut all = live::overview(&live::all_sessions(
        ctx.home,
        &base_dir(),
        crate::model::time::now_js(),
    ));
    if let Some(fields) = all.as_object_mut() {
        fields.insert(
            "teams".to_owned(),
            crate::router::sessions::shelf::list(ctx.home).into(),
        );
    }
    all
}

/// The `cdeck` commands this area owns.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    commands::run(parsed, env)
}
