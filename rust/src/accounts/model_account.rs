//! Adding an account that serves models and nothing more (`ProviderId::Google` and every row of the
//! provider table): the way it is let in, what its provider asks for beside that, and how it is
//! paid for. Its credential is a key, stored here; a sign-in to a subscription, made next
//! (`accounts::oauth_flow`); or the vendor's own command, which holds the login itself.
//!
//! A key says how it is paid for where it is added, since nothing else can say it later and a
//! key without a budget is never spent. A subscription is one by itself.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::accounts::create::save_registry;
use crate::accounts::google;
use crate::accounts::store::{self, GivenKey};
use crate::model::env::Env;
use crate::model::keychain::Keychain;
use crate::model::paths::{Home, PathError, folds_case, validate_profile_name};
use crate::model::registry::{Profile, Registry};
use crate::model::roles::Role;
use crate::providers::limits::{Limits, Plan};
use crate::providers::{ProviderId, Way, driver, keyed};

/// What a new account is asked to be.
#[derive(Debug, Clone, PartialEq)]
pub struct New {
    pub name: String,
    pub provider: ProviderId,
    /// The way in; `None` is the provider's first.
    pub way: Option<Way>,
    /// What its provider asks for beside the credential (`Driver::asks`).
    pub asked: BTreeMap<String, String>,
    /// The declared limits (`null` for none).
    pub limits: Value,
    pub api_key: String,
    /// Whose account it is, when the owner states it.
    pub email: String,
}

/// Why an account was not added.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error(transparent)]
    Name(#[from] PathError),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Store(String),
}

/// What was added, and what the owner should know about it.
#[derive(Debug)]
pub struct Added {
    pub profile: Profile,
    /// `keychain` or `file`; `None` where no key was stored.
    pub location: Option<&'static str>,
    pub warnings: Vec<String>,
}

/// What a provider makes of an account beyond its credential.
#[derive(Debug, Default)]
pub struct Terms {
    pub identity: Option<String>,
    pub roles: Vec<Role>,
    pub warnings: Vec<String>,
}

/// The way in asked for, or the provider's first.
fn way_of(provider: ProviderId, asked: Option<Way>) -> Result<Way, AddError> {
    let mut ways = driver(provider)
        .auth()
        .iter()
        .filter(|scheme| scheme.enabled)
        .filter_map(|scheme| scheme.kind.way());
    match asked {
        None => ways.next(),
        Some(way) => ways.find(|one| *one == way),
    }
    .ok_or_else(|| {
        AddError::Refused(match asked {
            Some(way) => format!("{provider} is not signed in to by \"{}\".", way.as_str()),
            None => format!("{provider} has no way to sign in."),
        })
    })
}

/// The limits, read strictly. A key states how it is paid for, but for Google's, which is free
/// where nothing is said.
fn limits_of(asked: &New, way: Way) -> Result<Limits, AddError> {
    let unstated = match (way, asked.provider) {
        (Way::Subscription, _) => Plan::Subscription,
        (_, ProviderId::Google) => Plan::Free,
        _ => keyed::UNSTATED,
    };
    let limits = Limits::check(&asked.limits, unstated).map_err(AddError::Refused)?;
    if limits.plan == keyed::UNSTATED {
        return Err(AddError::Refused(
            "Say how this account is paid for: limits with a plan of metered (dailyBudgetUsd), credits (monthlyUsd), subscription or free."
                .to_owned(),
        ));
    }
    if way == Way::Subscription && limits.plan != Plan::Subscription {
        return Err(AddError::Refused(
            "An account signed in to a subscription is paid for by it; its limits can only name rates."
                .to_owned(),
        ));
    }
    Ok(limits)
}

/// What the ledger files the account under when its company names none: its first name here, which
/// a rename does not change, so its budget is not forgotten with the name.
fn own_identity(registry: &Registry, provider: ProviderId, name: &str) -> String {
    let taken = |identity: &str| {
        let mut held = registry
            .profiles
            .iter()
            .filter_map(|p| p.identity.as_deref());
        held.any(|one| one == identity)
    };
    let first = format!("{provider}:{name}");
    if !taken(&first) {
        return first;
    }
    (2..=registry.profiles.len() + 1)
        .map(|n| format!("{first}-{n}"))
        .find(|next| !taken(next))
        .unwrap_or(first)
}

/// Create the profile and store its key: the key first, the registry entry second, and the key
/// taken away again if the registry refuses, so nothing half-made lingers.
///
/// # Errors
///
/// The name, the way in, what the provider asks for or the limits are refused, the key is
/// missing, or it could not be stored.
pub fn add(
    home: &Home,
    env: &Env,
    kc: &impl Keychain,
    registry: &mut Registry,
    asked: &New,
    now: Now,
) -> Result<Added, AddError> {
    let taken = registry.names();
    let name = validate_profile_name(&asked.name, taken.iter().map(String::as_str), folds_case())?;
    let way = way_of(asked.provider, asked.way)?;
    let row = keyed::row(asked.provider.as_str());
    let limits = limits_of(asked, way)?;
    let mut terms = if asked.provider == ProviderId::Google {
        google::terms(home, registry, asked, &limits).map_err(AddError::Refused)?
    } else {
        Terms::default()
    };
    let api_key = asked.api_key.trim();
    if way == Way::Key && api_key.is_empty() {
        return Err(AddError::Refused(format!(
            "A {} profile needs its API key.",
            driver(asked.provider).label()
        )));
    }
    // A sign-in brings its own address; what its site is was asked for.
    let endpoint = match row.filter(|_| way != Way::Subscription) {
        Some(row) => Some(
            row.endpoint(|name| env.pick(name).map(str::to_owned), &asked.asked)
                .map_err(AddError::Refused)?,
        ),
        None => None,
    };
    if terms.identity.is_none() && way != Way::Subscription {
        terms.identity = Some(own_identity(registry, asked.provider, &name));
    }
    let location = (way == Way::Key)
        .then(|| {
            let given = GivenKey {
                api_key: api_key.to_owned(),
                email: asked.email.trim().to_lowercase(),
                user_id: String::new(),
                key_name: String::new(),
                source: "manual".to_owned(),
            };
            store::save_key(home, registry, &name, &given, env, kc, now)
        })
        .transpose()
        .map_err(|e| AddError::Store(e.to_string()))?;
    let roles: Vec<&str> = terms.roles.iter().map(|role| role.as_str()).collect();
    let entry = json!({
        "name": name,
        "provider": asked.provider.as_str(),
        "auth": row.map(|_| way.as_str()),
        "asked": row.map(|_| &asked.asked),
        "endpoint": endpoint,
        "identity": terms.identity,
        "limits": asked.limits,
        "roles": roles,
    });
    let profile = registry
        .put(&entry, &now.iso(), &crate::accounts::support::cwd(), None)
        .map_err(|e| AddError::Store(e.to_string()))
        .and_then(|profile| {
            save_registry(home, registry).map_err(|e| AddError::Store(e.to_string()))?;
            Ok(profile)
        })
        .inspect_err(|_| {
            registry.remove(&name);
            if location.is_some() {
                let _ = store::delete_key(home, registry, &name, env, kc);
            }
        })?;
    tracing::info!(
        target: "profile",
        "model account added; name = {name}, provider = {}, way = {}",
        asked.provider,
        way.as_str()
    );
    Ok(Added {
        profile,
        location,
        warnings: terms.warnings,
    })
}
