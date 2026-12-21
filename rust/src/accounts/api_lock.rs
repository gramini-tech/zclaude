//! `POST profiles/{name}/lock` and `DELETE profiles/{name}/lock`: take a profile out of
//! contention for a while, or give it back (owner, 21 Dec 2026: use an account for other work
//! "that does not go through zclaude" without its usage running out). Only the registry
//! changes, through its one writer; the router's watcher sees the file and re-ranks.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::registry::Lock;
use serde_json::json;

use crate::accounts::api::io_error;
use crate::accounts::clock::Now;
use crate::accounts::create::save_registry;
use crate::accounts::support;

/// Longest `why` kept: it is a note on a row, not a document.
const WHY_CAP: usize = 200;

/// The lock a body asks for: `forMs` from now (none: until unlocked) and a `why`.
fn asked(call: &Call, now: Now) -> Result<Lock, ApiError> {
    let until = match call.body.get("forMs").filter(|v| !v.is_null()) {
        None => None,
        Some(span) => {
            let ms = span.as_u64().filter(|ms| *ms > 0).ok_or_else(|| {
                ApiError::invalid("forMs must be a whole number of milliseconds above 0.")
            })?;
            let end = now.ms.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX));
            Some(crate::model::time::iso(end))
        }
    };
    let why = call
        .field("why")
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| w.chars().take(WHY_CAP).collect::<String>());
    Ok(Lock { until, why })
}

/// `POST profiles/{name}/lock`: lock (or change the lock of) a profile.
pub fn lock(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let mut registry = support::registry(ctx.home);
    if registry.get(name).is_none() {
        return Err(not_found(name));
    }
    let held = asked(call, Now::real())?;
    let until = held.until_ms().map(crate::model::time::whole_ms);
    registry.set_lock(name, Some(held.clone()));
    save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
    (ctx.emit)(json!({ "kind": "profiles", "lock": name }));
    Ok(json!({ "name": name, "locked": true, "until": until, "why": held.why }))
}

/// `DELETE profiles/{name}/lock`: the profile takes work again.
pub fn unlock(ctx: &Ctx<'_>, name: &str) -> Reply {
    let mut registry = support::registry(ctx.home);
    let Some(profile) = registry.get(name) else {
        return Err(not_found(name));
    };
    if profile.lock.is_some() {
        registry.set_lock(name, None);
        save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
    }
    (ctx.emit)(json!({ "kind": "profiles", "lock": name }));
    Ok(json!({ "name": name, "locked": false }))
}

fn not_found(name: &str) -> ApiError {
    ApiError::not_found(format!("There is no profile named \"{name}\"."))
        .with_hint("Run `zclaude account list` to see the names.")
}
