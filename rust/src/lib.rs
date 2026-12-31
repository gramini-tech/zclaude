//! cdeck: the daemon (router, console, API) and the command line, one library.
//! `model` is the machine's state as files; `router` the daemon; the rest are the
//! command areas, each answering its API paths and its commands.

pub mod accounts;
pub mod acp;
pub mod admin;
pub mod agui;
mod carried;
pub mod clock;
pub mod deck;
pub mod fleet;
pub mod former;
pub mod harness;
pub mod host;
pub mod house;
pub mod launch;
pub mod link;
pub mod mcp;
pub mod mirror;
pub mod model;
pub mod native;
pub mod ops;
pub mod phone;
pub mod providers;
pub mod router;
pub mod service;
pub mod session;
pub mod shared;
pub mod sync;
pub mod ui;
pub mod wire;

/// The daemon's side of the one API: every call goes to the area that owns its
/// path, in this order; `None` when no area does.
#[must_use]
pub fn answer(ctx: &model::api::Ctx<'_>, call: &model::api::Call) -> Option<model::api::Reply> {
    ops::api(ctx, call)
        .or_else(|| accounts::api(ctx, call))
        .or_else(|| launch::api(ctx, call))
        .or_else(|| accounts::servers::api(ctx, call))
        .or_else(|| service::api(ctx, call))
        .or_else(|| admin::api(ctx, call))
        .or_else(|| sync::api(ctx, call))
}
