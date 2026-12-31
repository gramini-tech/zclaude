//! A key that a person gives for an account, tried at its provider first.

use serde_json::{Value, json};

use super::access::Keeper;
use super::store::{ApiKey, save_key};
use crate::model::api::{ApiError, Ctx, ErrorKind, Reply};
use crate::model::registry::Profile;
use crate::providers::{Access, Credential, ProviderId};

/// The key that a person gave for `profile`, checked first where they ask for that.
pub(super) fn new_key(ctx: &Ctx<'_>, profile: &Profile, key: &Value, checked: bool) -> Reply {
    let mut given = ApiKey {
        api_key: text(key, "apiKey"),
        email: text(key, "email"),
        user_id: text(key, "userId"),
        key_name: text(key, "keyName"),
        source: Some(text(key, "source"))
            .filter(|source| !source.is_empty())
            .unwrap_or_else(|| "manual".to_owned()),
    };
    match (checked, profile.provider) {
        (false, _) => {}
        (true, ProviderId::Zai) => reject_bad_key(ctx, &given.api_key)?,
        (true, _) => refused_by_its_provider(ctx, profile, &given.api_key)?,
    }
    if given.email.is_empty() && profile.is_model_account() {
        // Replacing a key keeps the account it was stated under.
        given.email =
            crate::accounts::google::email_of(ctx.home, &profile.name).unwrap_or_default();
    }
    save_key(ctx.home, &profile.name, &given)
        .map_err(|why| ApiError::new(ErrorKind::Upstream, why))?;
    (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
    Ok(json!({ "name": profile.name }))
}

/// Whether an account's provider lets it in: its model list is asked for with what the account
/// holds. Only a refusal of the credential is one; a provider that does not answer, or that has
/// no list, says nothing about it.
pub(crate) fn accepted(ctx: &Ctx<'_>, profile: &Profile) -> Result<(), ApiError> {
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let Ok(access) = keeper.access(profile) else {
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
fn refused_by_its_provider(ctx: &Ctx<'_>, profile: &Profile, key: &str) -> Result<(), ApiError> {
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
        .access(profile)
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
