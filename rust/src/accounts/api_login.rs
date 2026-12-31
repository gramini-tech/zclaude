//! Signing a profile in and out over the API. The daemon runs every sign-in, whoever asked
//! ([`crate::accounts::oauth_flow`]), and keeps what it ends with for the whole fleet.

use serde_json::json;

use crate::accounts::access::Keeper;
use crate::accounts::api::require;
use crate::accounts::api_key::new_key;
use crate::accounts::binding::is_for;
use crate::accounts::probe::probe;
use crate::accounts::{login_flow, oauth_flow, support};
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::registry::Profile;
use crate::providers::driver;

/// `GET profiles/{name}/login`: how the profile's login stands now, and the sign-in that runs.
/// `POST` with a `step` runs one or ends the login, with a `key` stores that.
pub fn login(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let registry = support::registry(ctx.home);
    if call.method == "GET" {
        return Ok(stands(ctx, &require(&registry, name, None)?));
    }
    let profile = require(&registry, name, Some("be signed in to; it has no login"))?;
    match call.body.get("key").filter(|key| key.is_object()) {
        Some(key) => new_key(ctx, &profile, key, call.flag("check")),
        None => step(ctx, call, &profile),
    }
}

fn stands(ctx: &Ctx<'_>, profile: &Profile) -> serde_json::Value {
    let probed = probe(profile, ctx.home);
    let key = probed.key.as_ref();
    let provider = driver(profile.provider);
    json!({
        "name": profile.name,
        "signedIn": probed.signed_in,
        "identity": probed.identity,
        "credential": probed.credential.as_str(),
        // What it holds and where that comes from: what a sign-in form is made of.
        "holds": profile.scheme().map(|scheme| scheme.kind.holds()),
        "provider": provider.label(),
        "keysPage": provider.keys_page(),
        "key": key.map(|k| json!({ "source": k.source, "email": k.email })),
        "boundTo": is_for(profile),
        // What the person agrees to with a first sign-in.
        "notice": oauth_flow::notice(ctx, profile),
        "flow": login_flow::view(&profile.name),
    })
}

fn step(ctx: &Ctx<'_>, call: &Call, profile: &Profile) -> Reply {
    match call.field("step") {
        Some("start") => oauth_flow::start(ctx, call, profile),
        Some("code") => login_flow::paste(&profile.name, call.field("code").unwrap_or_default()),
        Some("cancel") => Ok(login_flow::cancel(&profile.name)),
        Some("logout") => logout(ctx, profile),
        _ => Err(ApiError::invalid("a login call needs a step or a key")),
    }
}

/// End what lets the account in, for the whole fleet (`cdeck account logout`).
fn logout(ctx: &Ctx<'_>, profile: &Profile) -> Reply {
    login_flow::cancel(&profile.name);
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let removed = keeper.sign_out(profile).map_err(ApiError::internal)?;
    (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
    Ok(json!({ "removed": removed }))
}
