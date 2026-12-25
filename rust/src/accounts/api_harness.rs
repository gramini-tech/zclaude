//! `PUT profiles/{name}/harness`: what does the work of the sessions that start on an account.
//! The registry's one writer keeps it; a launch and the daemon read it when they start one.

use serde_json::{Value, json};

use crate::accounts::api::io_error;
use crate::accounts::create::save_registry;
use crate::accounts::support;
use crate::harness;
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::registry::Profile;

/// Why sessions of `profile` cannot run on the harness called `id`, if they cannot.
fn refusal(profile: &Profile, id: &str) -> Option<ApiError> {
    let Some(known) = harness::find(id) else {
        return Some(
            ApiError::invalid(format!("There is no harness \"{id}\"."))
                .with_hint(format!("There are {}.", harness::for_accounts().join(", "))),
        );
    };
    let name = &profile.name;
    if known.signs_in() {
        return Some(ApiError::invalid(format!(
            "{id} works on logins of its own, never on an account of cdeck's."
        )));
    }
    (known.has_window() && profile.login.is_none()).then(|| {
        ApiError::invalid(format!(
            "{id} cannot sign in with \"{name}\": it serves models and holds no login for a program."
        ))
        .with_hint(format!("Its sessions run on {}.", harness::DEFAULT))
    })
}

/// What the sessions of `profile` run on, and what they could: `{"on", "can"}`.
pub fn runs(profile: &Profile) -> Value {
    let can: Vec<&str> = harness::for_accounts()
        .into_iter()
        .filter(|id| refusal(profile, id).is_none())
        .collect();
    let on = profile.harness.as_deref().or_else(|| can.first().copied());
    json!({ "on": on, "can": can })
}

/// `{"harness": "<id>"}`, or null for the usual one of such an account.
pub fn set(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let mut registry = support::registry(ctx.home);
    let Some(profile) = registry.get(name) else {
        return Err(
            ApiError::not_found(format!("There is no profile named \"{name}\"."))
                .with_hint("Run `cdeck account list` to see the names."),
        );
    };
    let wanted = match call.body.get("harness") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return Err(ApiError::invalid("harness is a name, or null.")),
    };
    if let Some(refused) = wanted.as_deref().and_then(|id| refusal(profile, id)) {
        return Err(refused);
    }
    if profile.harness != wanted {
        registry.set_harness(name, wanted.clone());
        save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
        (ctx.emit)(json!({ "kind": "profiles", "name": name }));
    }
    Ok(json!({ "name": name, "harness": wanted }))
}
