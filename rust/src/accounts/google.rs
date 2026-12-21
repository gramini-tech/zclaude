//! Adding a Google profile: a Gemini API key, the GCP project it belongs to, and the limits the
//! owner declares for it.
//!
//! A key does not name its project, and keys of one project share their limits, so the owner
//! states the project at `account add` and the profile's identity is `google:<project>`: a
//! second profile for the same project is refused. A profile starts as a researcher only (the
//! plan: "The Google profiles start as research only").
//!
//! The key is kept as Z.ai's are (`accounts::store`: the secure store, else a 0600 file in the
//! profile's own directory) and syncs like them. Free-tier traffic is used for training, so a
//! free profile takes no repository content (`providers::google::rule`) and one Google account
//! should hold one free project: two free profiles stated under the same email get a warning.

use std::path::Path;

use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::accounts::create::save_registry;
use crate::accounts::store::{self, GivenKey};
use crate::model::env::Env;
use crate::model::keychain::Keychain;
use crate::model::paths::{Home, PathError, folds_case, validate_profile_name};
use crate::model::registry::{Profile, Registry};
use crate::model::roles::Role;
use crate::model::store::{Read, read_json};
use crate::providers::ProviderId;
use crate::providers::google::{self, Limits, Plan};

/// What a new Google profile is asked to be.
#[derive(Debug, Clone, PartialEq)]
pub struct NewGoogle {
    pub name: String,
    /// The GCP project the key belongs to.
    pub project: String,
    /// The declared limits (`null` is Free with none declared).
    pub limits: Value,
    pub api_key: String,
    /// The Google account that owns the project, when the owner states it.
    pub email: String,
}

/// Why a Google profile was not added.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error(transparent)]
    Name(#[from] PathError),
    #[error(
        "\"{0}\" is not a GCP project id (6 to 30 lowercase letters, digits and hyphens, starting with a letter) or a project number."
    )]
    Project(String),
    #[error("{0}")]
    Limits(String),
    #[error("a Google profile needs its API key")]
    NoKey,
    #[error(
        "\"{existing}\" already holds project {project}: keys of one project share their limits, so they are one profile."
    )]
    SameProject { existing: String, project: String },
    #[error("{0}")]
    Store(String),
}

/// What was added, and what the owner should know about it.
#[derive(Debug)]
pub struct Added {
    pub profile: Profile,
    /// `keychain` or `file`.
    pub location: &'static str,
    pub warnings: Vec<String>,
}

/// The Google account email a profile was added under (kept beside its key), lowercased.
pub(crate) fn email_of(home: &Home, registry: &Registry, name: &str) -> Option<String> {
    let (_, file) = store::key_home(home, registry, name);
    match read_json(Path::new(&file)) {
        Read::Json(value) => value
            .get("email")
            .and_then(Value::as_str)
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty()),
        _ => None,
    }
}

fn is_free(profile: &Profile) -> bool {
    let declared = profile.limits.clone().map_or(Value::Null, Value::Object);
    Limits::from_declared(&declared).plan == Plan::Free
}

/// Create the profile and store its key: the key first, the registry entry second, and the key
/// taken away again if the registry refuses, so nothing half-made lingers.
///
/// # Errors
///
/// The name, project or limits are refused, the key is missing, the project is held by another
/// profile, or the key could not be stored.
pub fn add(
    home: &Home,
    env: &Env,
    kc: &impl Keychain,
    registry: &mut Registry,
    asked: &NewGoogle,
    now: Now,
) -> Result<Added, AddError> {
    let taken = registry.names();
    let name = validate_profile_name(&asked.name, taken.iter().map(String::as_str), folds_case())?;
    let project = asked.project.trim();
    if !google::is_project(project) {
        return Err(AddError::Project(asked.project.clone()));
    }
    let limits = Limits::check(&asked.limits).map_err(AddError::Limits)?;
    let api_key = asked.api_key.trim();
    if api_key.is_empty() {
        return Err(AddError::NoKey);
    }
    let identity = google::identity(project);
    if let Some(other) = registry
        .profiles
        .iter()
        .find(|p| p.provider == ProviderId::Google && p.identity.as_deref() == Some(&identity))
    {
        return Err(AddError::SameProject {
            existing: other.name.clone(),
            project: project.to_owned(),
        });
    }
    let email = asked.email.trim().to_lowercase();
    let mut warnings = Vec::new();
    if limits.plan == Plan::Free && !email.is_empty() {
        for other in registry
            .profiles
            .iter()
            .filter(|p| p.provider == ProviderId::Google && is_free(p))
        {
            if email_of(home, registry, &other.name).as_deref() == Some(email.as_str()) {
                warnings.push(format!(
                    "\"{}\" is also a free project of {email}. Google allows one free project per account; spreading free quota over several risks the account (Google APIs terms, section 2.d).",
                    other.name
                ));
            }
        }
    }
    let location = store::save_key(
        home,
        registry,
        &name,
        &GivenKey {
            api_key: api_key.to_owned(),
            email: email.clone(),
            user_id: String::new(),
            key_name: String::new(),
            source: "manual".to_owned(),
        },
        env,
        kc,
        now,
    )
    .map_err(|e| AddError::Store(e.to_string()))?;
    let entry = json!({
        "name": name,
        "provider": "google",
        "identity": identity,
        "limits": asked.limits,
        "roles": [Role::Researcher.as_str()],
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
            let _ = store::delete_key(home, registry, &name, env, kc);
        })?;
    if limits.plan == Plan::Free {
        warnings.push(
            "A free key's traffic is used by Google for training, so this profile takes only research that carries no repository content. Declare a metered or credits plan on a billing-enabled key to send it repository work."
                .to_owned(),
        );
    }
    tracing::info!(target: "profile", "google profile added; name = {name}, project = {project}");
    Ok(Added {
        profile,
        location,
        warnings,
    })
}
