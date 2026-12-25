//! The sync endpoints of the daemon's API (paths after `/__cdeck/api/`):
//!
//! | call | does |
//! |---|---|
//! | `GET sync` | the sync record, shaped as Node's `cdeck api sync` |
//! | `GET sync/requests` | the join requests standing in the vault now |
//! | `POST sync/on {email?}` | finish turning sync on: new session, first round, the watch job |
//! | `POST sync/off {erase?, forget?, yes?}` | leave the vault |
//! | `POST sync/now` | one round now |
//! | `POST sync/changed` | only announces a change on `api/events`: the watch job (its own process) calls it when it finds a join request, so open consoles and the editor refresh at once |
//! | `POST sync/approve {name?, requestId?}` | give a joining machine the vault key |
//! | `POST sync/deny {name}` | refuse a join request |
//! | `POST sync/remove {name}` | take another machine out of the vault |
//! | `POST sync/login {name, accounts?, replace?}` | start signing a machine's Claude accounts in; answers with the page to open |

use crate::model::api::{ApiError, Call, Ctx, ErrorKind, Reply};
use serde_json::{Value, json};

use crate::sync::devices::{Approval, Pending};
use crate::sync::engine::Outcome;
use crate::sync::error::SyncError;
use crate::sync::ops::{self, Approved, OffOptions};

impl From<SyncError> for ApiError {
    fn from(error: SyncError) -> Self {
        let message = error.to_string();
        match error {
            SyncError::Off => Self::invalid(message).with_hint("`cdeck sync on` turns it on."),
            SyncError::SignedOut(_) | SyncError::Removed => Self::invalid(message),
            SyncError::Busy => Self::conflict(message),
            SyncError::Unreachable(_) | SyncError::Drive(_) | SyncError::WrongVaultKey => {
                Self::new(ErrorKind::Upstream, message)
            }
            SyncError::Api(inner) => inner,
            _ => Self::internal(message),
        }
    }
}

/// The API calls this area answers; `None` when the path is not sync's.
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    let segments = call.segments();
    let ["sync", rest @ ..] = segments.as_slice() else {
        return None;
    };
    let reply = match (call.method.as_str(), rest) {
        ("GET", []) => ops::status(ctx.home).map_err(Into::into),
        ("GET", ["requests"]) => ops::requests(ctx.home, ctx.env)
            .map(|r| requests_value(&r))
            .map_err(Into::into),
        ("POST", ["on"]) => on(ctx, call),
        ("POST", ["off"]) => off(ctx, call),
        ("POST", ["changed"]) => Ok(json!({})),
        ("POST", ["now"]) => ops::now(ctx.home, ctx.env)
            .map(|o| outcome_value(&o))
            .map_err(Into::into),
        ("POST", ["approve"]) => approve(ctx, call),
        ("POST", ["deny"]) => deny(ctx, call),
        ("POST", ["remove"]) => remove(ctx, call),
        ("POST", ["login"]) => crate::sync::login_api::start(ctx, call),
        _ => Err(ApiError::not_found(format!(
            "no sync endpoint {} {}",
            call.method, call.path
        ))),
    };
    if reply.is_ok() && call.writes() {
        (ctx.emit)(json!({ "kind": "sync" }));
    }
    Some(reply)
}

#[must_use]
pub fn outcome_value(outcome: &Outcome) -> Value {
    json!({
        "applied": outcome.applied,
        "pushed": outcome.pushed,
        "conflicts": outcome.conflicts,
        "machines": outcome.machines,
        "pending": outcome.pending,
    })
}

fn requests_value(requests: &[Pending]) -> Value {
    Value::Array(requests.iter().map(request_value).collect())
}

fn request_value(request: &Pending) -> Value {
    json!({
        "machine": request.machine,
        "label": request.label,
        "code": request.code,
        "at": request.at,
        "requestId": request.request_id,
    })
}

fn remove(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let name = call
        .field("name")
        .ok_or_else(|| ApiError::invalid("Which machine?"))?;
    match ops::remove_machine(ctx.home, ctx.env, name)? {
        Some(label) => Ok(json!({ "removed": label })),
        None => Err(
            ApiError::not_found(format!("There is no machine {name:?}."))
                .with_hint("`cdeck machines` lists them."),
        ),
    }
}

fn on(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let enabled = ops::enable(ctx.home, ctx.env, call.field("email"))?;
    let round = match &enabled.outcome {
        Ok(outcome) => outcome_value(outcome),
        Err(error) => json!({ "error": error.to_string() }),
    };
    Ok(json!({
        "machine": enabled.machine,
        "label": enabled.label,
        "service": enabled.service.is_ok(),
        "detail": enabled.service.err(),
        "round": round,
    }))
}

fn off(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let options = OffOptions {
        erase: call.flag("erase"),
        forget: call.flag("forget"),
        yes: call.flag("yes"),
    };
    let left = ops::off(ctx.home, ctx.env, options)?;
    Ok(json!({
        "off": true,
        "erased": left.erased,
        "journalDeleted": left.journal_deleted,
        "warnings": left.warnings,
    }))
}

fn approve(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let name = call.field("name").or_else(|| call.field("machine"));
    Ok(
        match ops::approve_request(ctx.home, ctx.env, name, call.field("requestId"))? {
            Approved::Nobody => json!({ "result": "nobody" }),
            Approved::Several(waiting) => {
                json!({ "result": "several", "requests": requests_value(&waiting) })
            }
            Approved::Done(answer, request) => json!({
                "result": match answer {
                    Approval::Granted => "granted",
                    Approval::Already => "already",
                    Approval::Gone => "gone",
                    Approval::Changed => "changed",
                    Approval::Expired => "expired",
                },
                "machine": request.machine,
                "label": request.label,
            }),
        },
    )
}

fn deny(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let machine = call
        .field("name")
        .or_else(|| call.field("machine"))
        .ok_or_else(|| {
            ApiError::invalid("Which machine?").with_hint("cdeck sync deny <machine>")
        })?;
    Ok(json!({ "removed": ops::deny_request(ctx.home, ctx.env, machine)? }))
}
