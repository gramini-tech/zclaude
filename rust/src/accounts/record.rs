//! An account as every machine of the fleet has it. What a record does not hold was taken away on
//! the machine that wrote it, and what is this machine's own (its folder, its harness, the roles of
//! one that runs sessions) stays. An account without a folder is added by its record alone: nothing
//! asks its server or its provider, which may be out of reach just now.

use serde_json::{Map, Value, json};

use crate::accounts::api::{change_share, io_error, share_of};
use crate::accounts::clock::Now;
use crate::accounts::create::{NewProfile, create_profile, save_registry};
use crate::accounts::support;
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::paths::validate_profile_name;
use crate::model::registry::{Profile, PutError, Registry, has_login};
use crate::providers::ProviderId;

/// The fields that travel as they stand.
const PLAIN: [&str; 8] = [
    "label", "auth", "asked", "endpoint", "limits", "identity", "headers", "lock",
];

/// The record of `profile` that is the same on every machine.
#[must_use]
pub fn portable(profile: &Profile) -> Value {
    let mut record = profile.to_value();
    let Some(fields) = record.as_object_mut() else {
        return Value::Null;
    };
    // An account with no login does not say what it is for; its roles are part of what it is.
    let more: &[&str] = if profile.is_model_account() {
        &["provider", "server", "login", "roles"]
    } else {
        &["provider", "server", "login"]
    };
    fields.retain(|name, _| PLAIN.contains(&&**name) || more.contains(&&**name));
    if let Some(login) = fields.get_mut("login").and_then(Value::as_object_mut) {
        login.shift_remove("dir");
    }
    record
}

/// `PUT profiles/{name}/record`.
pub fn put(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let given = call.body.as_object();
    let given = given.ok_or_else(|| ApiError::invalid("A profile's record is an object."))?;
    hold(ctx, name, given).map(|()| json!({ "name": name }))
}

/// Make the account `name` what the record `given` says, and add it where it is not here.
///
/// # Errors
///
/// The record is not one that this cdeck reads, or it was not written.
pub fn hold(ctx: &Ctx<'_>, name: &str, given: &Map<String, Value>) -> Result<(), ApiError> {
    let mut registry = support::registry(ctx.home);
    let held = match registry.get(name) {
        Some(held) => held.clone(),
        None => add(ctx, &mut registry, name, given)?,
    };
    let share = of_login(given, "share").filter(|_| held.share().is_some());
    let shared = share.map(|share| share_as(ctx, &held, share));
    shared.transpose()?;
    write(ctx, &held, given)?;
    (ctx.emit)(json!({ "kind": "profiles", "name": name }));
    Ok(())
}

fn of_login<'a>(given: &'a Map<String, Value>, part: &str) -> Option<&'a Value> {
    let part = given.get("login")?.get(part);
    part.filter(|part| !part.is_null())
}

fn share_as(ctx: &Ctx<'_>, held: &Profile, share: &Value) -> Result<(), ApiError> {
    change_share(ctx, held, share_of(Some(share))?, Now::real()).map(|_| ())
}

fn write(ctx: &Ctx<'_>, held: &Profile, given: &Map<String, Value>) -> Result<(), ApiError> {
    let mut registry = support::registry(ctx.home);
    let patch = patch_of(held, given, of_login(given, "account"));
    let patched = registry.patch(&held.name, &patch);
    let patched = patched.map_err(invalid)?;
    patched.ok_or_else(|| ApiError::internal(format!("{} is not here", held.name)))?;
    save_registry(ctx.home, &registry).map_err(|e| io_error(&e))
}

/// The provider that a record names.
///
/// # Errors
///
/// None that this cdeck knows: a later one wrote the record.
pub fn provider_of(given: &Map<String, Value>) -> Result<ProviderId, ApiError> {
    let word = given.get("provider").and_then(Value::as_str);
    let word = word.ok_or_else(|| ApiError::invalid("The record names no provider."))?;
    ProviderId::parse(word).ok_or_else(|| {
        ApiError::invalid(format!("this cdeck does not know the provider {word}"))
            .with_hint("Update it: cdeck update")
    })
}

fn invalid(why: impl std::fmt::Display) -> ApiError {
    ApiError::invalid(why.to_string())
}

fn add(
    ctx: &Ctx<'_>,
    registry: &mut Registry,
    name: &str,
    given: &Map<String, Value>,
) -> Result<Profile, ApiError> {
    let provider = provider_of(given)?;
    if has_login(provider) {
        // Its folder is made as `account add` makes it.
        let asked = NewProfile {
            name: name.to_owned(),
            provider,
            share: share_of(of_login(given, "share"))?,
            mcp: false,
            trust: false,
        };
        let made = create_profile(ctx.home, ctx.env, registry, &asked, Now::real());
        return made.map(|(profile, _)| profile).map_err(invalid);
    }
    let name = validate_profile_name(name, []).map_err(invalid)?;
    let put = put_served(registry, name, given).map_err(invalid);
    save_registry(ctx.home, registry).map_err(|e| io_error(&e))?;
    put
}

/// Register an account that has no folder.
fn put_served(
    registry: &mut Registry,
    name: String,
    given: &Map<String, Value>,
) -> Result<Profile, PutError> {
    let mut entry = given.clone();
    // What a server is stands beside the rest where a profile is put.
    if let Some(Value::Object(server)) = entry.remove("server") {
        entry.extend(server);
    }
    entry.insert("name".into(), name.into());
    registry.put(
        &Value::Object(entry),
        &Now::real().iso(),
        &support::cwd(),
        None,
    )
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
