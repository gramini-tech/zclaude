//! Signing a profile in and out over the API. A profile is one account for its
//! whole life: a sign-in that lands on any other is undone, and an account that
//! changed gets a new profile.
//!
//! The interactive step (Claude Code's own `auth login`, the browser) runs in the
//! command line's process; the state around it is the daemon's. So a sign-in is
//! two calls: `begin` takes a snapshot of the login as it stands and holds it,
//! `finish` judges the login the sign-in left behind and either binds the
//! account or puts the snapshot back. A snapshot that was never read is never
//! promised as a rollback.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::registry::{Binding, Profile, Registry};
use crate::providers::{Access, AuthKind, Credential};
use getrandom::fill;
use serde_json::{Value, json};

use crate::accounts::access::Keeper;
use crate::accounts::api::{io_error, require};
use crate::accounts::binding::{
    Snapshot, bound_elsewhere, describe_binding, restore_login, snapshot_login,
};
use crate::accounts::clock::Now;
use crate::accounts::identity::binding_of;
use crate::accounts::probe::probe;
use crate::accounts::settle;
use crate::accounts::support;

/// A snapshot held between `begin` and `finish`.
struct Held {
    at_ms: i64,
    snapshot: Snapshot,
}

/// The snapshots of the sign-ins in flight. They die with the daemon, and are
/// dropped an hour after they were taken.
static HELD: Mutex<Option<HashMap<String, Held>>> = Mutex::new(None);
const HELD_FOR_MS: i64 = 60 * 60 * 1000;

pub(crate) fn hold(snapshot: Snapshot, now: Now) -> String {
    let mut bytes = [0u8; 16];
    let _ = fill(&mut bytes);
    let handle: String = crate::model::paths::hex(&bytes);
    let mut guard = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, held| now.ms - held.at_ms < HELD_FOR_MS);
    map.insert(
        handle.clone(),
        Held {
            at_ms: now.ms,
            snapshot,
        },
    );
    handle
}

pub(crate) fn take(handle: &str) -> Option<Snapshot> {
    let mut guard = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.as_mut()?.remove(handle).map(|held| held.snapshot)
}

/// `GET profiles/{name}/login`: how the profile's login stands now.
/// `POST` with `{step: "begin"}` takes the snapshot, `{step: "finish", handle}`
/// judges the sign-in, `{key: {...}}` stores a key. `DELETE` forgets the
/// shadow (the command line has run `claude auth logout`).
pub fn login(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let kc = support::keychain();
    match call.method.as_str() {
        "GET" => {
            let registry = support::registry(ctx.home);
            let profile = require(&registry, name, None)?;
            let security = crate::model::credentials::SystemSecurity;
            let probed = probe(&profile, ctx.home, ctx.env, &security, &kc);
            Ok(json!({
                "name": profile.name,
                "signedIn": probed.signed_in,
                "identity": probed.identity,
                "credential": probed.credential.as_str(),
                // What it holds and where that comes from: what a sign-in form is made of.
                "holds": profile.scheme().map(|scheme| scheme.kind.holds()),
                "provider": crate::providers::driver(profile.provider).label(),
                "keysPage": crate::providers::driver(profile.provider).keys_page(),
                "service": probed.service,
                "key": probed.key.as_ref().map(|k| json!({ "source": k.source, "email": k.email })),
                "binding": crate::accounts::list::binding_summary(&profile, probed.identity.as_ref()),
                // What the person agrees to with a first sign-in.
                "notice": crate::accounts::oauth_flow::notice(ctx, &profile),
                "flow": crate::accounts::login_flow::view(&profile.name),
            }))
        }
        "POST" => post(ctx, call, name, &kc),
        "DELETE" => {
            let registry = support::registry(ctx.home);
            let profile = require(&registry, name, Some("be signed out; it has no login"))?;
            if let Some(dir) = profile.dir() {
                crate::accounts::shadow::forget(ctx.home, dir, ctx.env, &kc);
            }
            Ok(json!({ "name": profile.name }))
        }
        _ => Err(ApiError::invalid("not a login call")),
    }
}

fn post(
    ctx: &Ctx<'_>,
    call: &Call,
    name: &str,
    kc: &impl crate::model::keychain::Keychain,
) -> Reply {
    let registry = support::registry(ctx.home);
    let profile = require(&registry, name, Some("be signed in to; it has no login"))?;
    let now = Now::real();
    if let Some(key) = call.body.get("key").filter(|key| key.is_object()) {
        let checked = call.flag("check");
        if checked && profile.provider == crate::providers::ProviderId::Zai {
            reject_bad_key(ctx, &text(key, "apiKey"))?;
        } else if checked {
            refused_by_its_provider(ctx, &registry, &profile, &text(key, "apiKey"))?;
        }
        let mut email = text(key, "email");
        if email.is_empty() && profile.is_model_account() {
            // Replacing a key keeps the account it was stated under.
            email = crate::accounts::google::email_of(ctx.home, &registry, &profile.name)
                .unwrap_or_default();
        }
        let given = crate::accounts::store::GivenKey {
            api_key: text(key, "apiKey"),
            email,
            user_id: text(key, "userId"),
            key_name: text(key, "keyName"),
            source: key
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("manual")
                .to_owned(),
        };
        let location = crate::accounts::store::save_key(
            ctx.home,
            &registry,
            &profile.name,
            &given,
            ctx.env,
            kc,
            now,
        )
        .map_err(|e| ApiError::new(crate::model::api::ErrorKind::Upstream, e.to_string()))?;
        (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
        return Ok(json!({ "location": location, "name": profile.name }));
    }
    // The driver's scheme says which steps this profile has: Claude Code's own browser sign-in
    // where it is declared, a stored key to forget where the credential is a key.
    let kind = profile.scheme().map(|scheme| scheme.kind);
    let claude_signs_in = kind == Some(AuthKind::OAuthLineage);
    let we_sign_in = kind == Some(AuthKind::SubscriptionOAuth);
    let security = crate::model::credentials::SystemSecurity;
    match call.field("step") {
        Some("start") if claude_signs_in => crate::accounts::login_flow::start(ctx, call, &profile),
        Some("start") if we_sign_in => crate::accounts::oauth_flow::start(ctx, call, &profile),
        Some("code") => crate::accounts::login_flow::paste(&profile.name, call),
        Some("cancel") => Ok(crate::accounts::login_flow::cancel(&profile.name)),
        Some("logout") if claude_signs_in => crate::accounts::login_flow::logout(ctx, &profile),
        Some("begin") => {
            let dir = profile.dir().unwrap_or_default().to_owned();
            let snapshot = snapshot_login(&dir, ctx.env, &security).map_err(|e| io_error(&e))?;
            let service = snapshot.service.clone();
            Ok(json!({ "handle": hold(snapshot, now), "service": service }))
        }
        Some("finish") => {
            let handle = call.field("handle").unwrap_or_default();
            let Some(snapshot) = take(handle) else {
                return Err(
                    ApiError::invalid("that sign-in is no longer known to the daemon")
                        .with_hint("Run `cdeck account login` again."),
                );
            };
            finish(ctx, call, &profile, &snapshot, &security, kc, now)
        }
        // The sign-in did not finish (Claude Code's login was interrupted or refused): the snapshot is dropped.
        Some("abandon") => {
            let _ = take(call.field("handle").unwrap_or_default());
            Ok(json!({ "ok": false, "abandoned": true }))
        }
        // A key or a sign-in of ours, taken off this machine (`cdeck account logout`).
        Some("logout") => {
            crate::accounts::login_flow::cancel(&profile.name);
            let keeper = Keeper {
                home: ctx.home,
                env: ctx.env,
            };
            let removed = keeper.sign_out(&registry, &profile);
            (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
            Ok(json!({ "removed": removed }))
        }
        _ => Err(ApiError::invalid("a login call needs a step or a key")),
    }
}

/// Whether an account's provider lets it in: its model list is asked for with what the account
/// holds. Only a refusal of the credential is one; a provider that does not answer, or that has
/// no list, says nothing about it.
pub(crate) fn accepted(
    ctx: &Ctx<'_>,
    registry: &Registry,
    profile: &Profile,
) -> Result<(), ApiError> {
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let Ok(access) = keeper.access(registry, profile) else {
        return Ok(());
    };
    asked(profile, &access)
}

fn asked(profile: &Profile, access: &Access) -> Result<(), ApiError> {
    let driver = crate::providers::driver(profile.provider);
    match driver.catalog(access) {
        Err(why) if why.starts_with("HTTP 401") || why.starts_with("HTTP 403") => Err(
            ApiError::invalid(format!("{} refused that key ({why}).", driver.label())),
        ),
        _ => Ok(()),
    }
}

/// The same for a key that is to replace the one held, which stays until this one is let in.
fn refused_by_its_provider(
    ctx: &Ctx<'_>,
    registry: &Registry,
    profile: &Profile,
    key: &str,
) -> Result<(), ApiError> {
    let exchanged = crate::providers::keyed::row(profile.provider.as_str())
        .is_some_and(|row| row.token().is_some());
    if exchanged {
        return Ok(());
    }
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let mut access = keeper
        .access(registry, profile)
        .unwrap_or_else(|_| Access::new(profile.endpoint.as_deref(), Credential::None));
    access.credential = Credential::Secret(key.trim().to_owned());
    asked(profile, &access)
}

/// A key Z.ai refuses is not stored (the command line checks the same way before it stores).
fn reject_bad_key(ctx: &Ctx<'_>, key: &str) -> Result<(), ApiError> {
    let config = crate::accounts::zai::Config::from_env(ctx.env);
    let check =
        crate::accounts::zai::api::check_key(key, &config).map_err(super::api::api_error)?;
    if check.status == crate::accounts::zai::api::KeyStatus::Rejected {
        let detail = check.detail.map(|d| format!(": {d}")).unwrap_or_default();
        return Err(ApiError::invalid(format!(
            "Z.ai rejected that key (HTTP {}{detail}).",
            check.http_status
        ))
        .with_hint(format!(
            "Copy a coding-plan key from {}.",
            crate::accounts::zai::CONSOLE_KEYS_URL
        )));
    }
    Ok(())
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Judge the login the sign-in left behind.
pub(crate) fn finish(
    ctx: &Ctx<'_>,
    call: &Call,
    profile: &crate::model::registry::Profile,
    snapshot: &Snapshot,
    security: &impl crate::model::credentials::Security,
    kc: &impl crate::model::keychain::Keychain,
    now: Now,
) -> Reply {
    let registry = support::registry(ctx.home);
    let dir = profile.dir().unwrap_or_default().to_owned();
    let probed = probe(profile, ctx.home, ctx.env, security, kc);
    let found = binding_of(probed.identity.as_ref());
    let taken = bound_elsewhere(&settle::others(&registry, &profile.name), found.as_ref());
    let (ok, why, fix) = judge(profile, &dir, found.as_ref(), taken.as_deref());
    if !ok {
        // Never left holding the wrong account: signed out instead, which a sign-in fixes.
        let restored = restore_login(&dir, snapshot, ctx.env, kc);
        if !restored {
            let _ = crate::accounts::probe::forget_credential(&dir, ctx.env, kc);
        }
        return Ok(json!({
            "ok": false,
            "why": why,
            "fix": fix,
            "restored": restored,
            "hadLogin": snapshot.credential.is_some() || snapshot.identity.is_some(),
        }));
    }
    let Some(found) = found else {
        return Err(ApiError::internal(
            "the sign-in named an account and then did not",
        ));
    };
    let mut registry = registry;
    let Some(bound) = profile.account() else {
        settle::bind_account(&mut registry, ctx.home, profile, &found, now)
            .map_err(|e| io_error(&e))?;
        let bound_profile = registry
            .get(&profile.name)
            .cloned()
            .unwrap_or_else(|| profile.clone());
        let _ = crate::accounts::shadow::keep(ctx.home, &bound_profile, ctx.env, security, kc);
        (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
        return Ok(json!({ "ok": true, "as": describe_binding(Some(&found)), "bound": true }));
    };
    let _ = bound;
    let _ = call;
    crate::accounts::shadow::keep(ctx.home, profile, ctx.env, security, kc)
        .map_err(|e| io_error(&e))?;
    Ok(json!({ "ok": true, "as": describe_binding(Some(&found)), "bound": false }))
}

/// Whether the account a sign-in landed on is the one this profile is for. Three
/// ways it is not, and all three end the same way: the sign-in is undone.
#[must_use]
pub fn judge(
    profile: &crate::model::registry::Profile,
    dir: &str,
    found: Option<&Binding>,
    taken: Option<&str>,
) -> (bool, String, Option<String>) {
    let no = |why: String, fix: String| (false, why, Some(fix));
    let Some(found) = found else {
        return no(
            format!(
                "{}/.claude.json names no account after that sign-in, so it cannot be checked to be \"{}\"'s",
                dir, profile.name
            ),
            format!("Run `cdeck account login {}` again.", profile.name),
        );
    };
    if let Some(taken) = taken {
        return no(
            format!("{} is already \"{taken}\"", describe_binding(Some(found))),
            format!(
                "Two profiles on one account share one quota and report the same usage. Sign in as the other account, or remove \"{taken}\" first."
            ),
        );
    }
    if let Some(bound) = profile.account()
        && !bound.same_account(found)
    {
        let landed = describe_binding(Some(found));
        return no(
            format!(
                "\"{}\" is for {}, and that sign-in landed on {landed}",
                profile.name,
                describe_binding(Some(bound))
            ),
            format!(
                "One address can hold two accounts: pick the other organisation on the consent screen. For {landed}, add a profile of its own: `cdeck account add <name>`."
            ),
        );
    }
    (true, String::new(), None)
}
