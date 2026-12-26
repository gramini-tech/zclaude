//! `PUT profiles/{name}/record`: make a profile what the vault says it is. The record is the one
//! that syncs (`sync::local::portable`): what it does not hold was taken away on the machine that
//! wrote it, and what is this machine's own (its folder, its roles, its harness) stays. A profile
//! without a folder is added by its record alone: nothing asks its server or its provider, which
//! may be out of reach just now.

use serde_json::{Map, Value, json};

use crate::accounts::api::{change_share, io_error, require, share_of};
use crate::accounts::clock::Now;
use crate::accounts::create::save_registry;
use crate::accounts::support;
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::registry::{Profile, Registry, has_login};
use crate::providers::ProviderId;

/// The fields that travel as they stand.
const PLAIN: [&str; 8] = [
    "label", "auth", "asked", "endpoint", "limits", "identity", "headers", "lock",
];

pub fn put(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let Some(given) = call.body.as_object() else {
        return Err(ApiError::invalid("A profile's record is an object."));
    };
    let mut registry = support::registry(ctx.home);
    let provider = given.get("provider").and_then(Value::as_str);
    if registry.get(name).is_none()
        && provider
            .and_then(ProviderId::parse)
            .is_some_and(|p| !has_login(p))
    {
        let mut entry = given.clone();
        // What a server is stands beside the rest where a profile is put.
        if let Some(Value::Object(server)) = entry.remove("server") {
            entry.extend(server);
        }
        entry.insert("name".into(), name.into());
        registry
            .put(
                &Value::Object(entry),
                &Now::real().iso(),
                &support::cwd(),
                None,
            )
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        return saved(ctx, &registry, name);
    }
    let held = require(&registry, name, None)?;
    let login = |part: &str| {
        let part = given.get("login")?.get(part)?;
        (!part.is_null()).then_some(part)
    };
    if held.share().is_some()
        && let Some(share) = login("share")
    {
        change_share(ctx, &held, share_of(Some(share))?, Now::real())?;
    }
    // Read again: what is shared is in it now.
    registry = support::registry(ctx.home);
    registry
        .patch(name, &patch_of(&held, given, login("account")))
        .map_err(|e| ApiError::invalid(e.to_string()))?;
    saved(ctx, &registry, name)
}

fn saved(ctx: &Ctx<'_>, registry: &Registry, name: &str) -> Reply {
    save_registry(ctx.home, registry).map_err(|e| io_error(&e))?;
    (ctx.emit)(json!({ "kind": "profiles", "name": name }));
    Ok(json!({ "name": name }))
}

fn patch_of(held: &Profile, given: &Map<String, Value>, account: Option<&Value>) -> Value {
    let field = |name: &str| given.get(name).cloned().unwrap_or(Value::Null);
    let mut patch: Map<String, Value> = PLAIN
        .iter()
        .map(|name| ((*name).to_owned(), field(name)))
        .collect();
    // A server is what such a profile is: a record without one changes nothing about it.
    if let Some(server) = given.get("server") {
        patch.insert("server".into(), server.clone());
    }
    if held.is_model_account() {
        patch.insert("roles".into(), field("roles"));
    }
    // Nobody has signed in there yet: whom it is for here still stands.
    if let Some(account) = account {
        patch.insert("account".into(), account.clone());
    }
    Value::Object(patch)
}
