//! What a Gemini API key is bound to: the GCP project it belongs to.
//!
//! A key does not name its project, and keys of one project share their limits, so the owner
//! states the project at `account add` and the profile's identity is `google:<project>`: a
//! second profile for the same project is refused. A profile starts as a researcher only (the
//! plan: "The Google profiles start as research only").
//!
//! Free-tier traffic is used for training, so a free profile takes no repository content
//! (`providers::google::rule`) and one Google account should hold one free project: two free
//! profiles stated under the same email get a warning.

use std::path::Path;

use serde_json::Value;

use crate::accounts::model_account::{New, Terms};
use crate::accounts::store;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::roles::Role;
use crate::model::store::{Read, read_json};
use crate::providers::ProviderId;
use crate::providers::google;
use crate::providers::limits::{Limits, Plan};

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
    Limits::from_declared(&declared, Plan::Free).plan == Plan::Free
}

/// The project as the account, the role it starts with and what its plan means for its traffic.
///
/// # Errors
///
/// The project is not one, or another profile holds it.
pub fn terms(
    home: &Home,
    registry: &Registry,
    asked: &New,
    limits: &Limits,
) -> Result<Terms, String> {
    let given = asked.asked.get(google::PROJECT).map_or("", String::as_str);
    let project = given.trim();
    if !google::is_project(project) {
        return Err(format!(
            "\"{given}\" is not a GCP project id (6 to 30 lowercase letters, digits and hyphens, starting with a letter) or a project number."
        ));
    }
    let identity = google::identity(project);
    let others = || {
        let profiles = registry.profiles.iter();
        profiles.filter(|p| p.provider == ProviderId::Google)
    };
    if let Some(other) = others().find(|p| p.identity.as_deref() == Some(&identity)) {
        return Err(format!(
            "\"{}\" already holds project {project}: keys of one project share their limits, so they are one profile.",
            other.name
        ));
    }
    let mut warnings = Vec::new();
    if limits.plan == Plan::Free {
        let email = asked.email.trim().to_lowercase();
        let same = |p: &&Profile| {
            is_free(p) && email_of(home, registry, &p.name).as_deref() == Some(email.as_str())
        };
        for other in others().filter(same) {
            warnings.push(format!(
                "\"{}\" is also a free project of {email}. Google allows one free project per account; spreading free quota over several risks the account (Google APIs terms, section 2.d).",
                other.name
            ));
        }
        warnings.push(
            "A free key's traffic is used by Google for training, so this profile takes only research that carries no repository content. Declare a metered or credits plan on a billing-enabled key to send it repository work."
                .to_owned(),
        );
    }
    Ok(Terms {
        identity: Some(identity),
        roles: vec![Role::Researcher],
        warnings,
    })
}
