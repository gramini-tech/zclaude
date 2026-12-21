//! What a launch says about the account a profile is about to run as, on the
//! launcher's behalf. A profile's account can change from outside zclaude
//! (`/login` in a session, a plain `claude` in its directory), and a profile
//! running as another account makes its usage row, plan size and every rotation
//! decision describe someone else (owner, 20 Dec 2026: wrong accounts are never
//! linked to profiles; an account that changed gets a new profile). So the
//! shadow of its own login is put back, and kept current while it matches; with
//! no shadow to put back, the launch is refused.
//!
//! A profile with no binding (signed in outside zclaude) acquires one here: the
//! first launch is when the profile is being used as that account.

use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::providers::ProviderId;
use serde_json::Value;

use crate::accounts::binding::{AccountState, account_state, bound_elsewhere, describe_binding};
use crate::accounts::shadow;
use crate::model::keychain::Keychain;

/// What the launcher must say, or why it may not start.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// `(level, text)`: `warn` or `info`, printed in order.
    pub lines: Vec<(&'static str, String)>,
    /// The launch is refused: the message and the hint.
    pub refused: Option<(String, String)>,
    /// The profile was bound to the account it holds, and now has one.
    pub bound: bool,
}

/// The account a profile is bound to, with when it was bound.
pub fn bind_account(
    registry: &mut Registry,
    home: &Home,
    profile: &Profile,
    found: &crate::model::registry::Binding,
    now: crate::accounts::clock::Now,
) -> Result<(), std::io::Error> {
    let patch = serde_json::json!({ "account": {
        "accountUuid": found.account_uuid,
        "organizationUuid": found.organization_uuid,
        "email": found.email,
        "organization": found.organization,
        "boundAt": now.iso(),
    }});
    registry
        .patch(&profile.name, &patch)
        .map_err(std::io::Error::other)?;
    crate::accounts::create::save_registry(home, registry)?;
    tracing::info!(target: "profile", "bound to an account; name = {}, accountUuid = {}", profile.name, found.account_uuid);
    Ok(())
}

/// Check which account a profile is about to run as, and say so when it is not the one it means.
pub fn report_account(
    registry: &mut Registry,
    home: &Home,
    profile: &Profile,
    env: &Env,
    security: &impl Security,
    kc: &impl Keychain,
    now: crate::accounts::clock::Now,
) -> Result<Report, std::io::Error> {
    let mut report = Report::default();
    if profile.provider != ProviderId::Anthropic {
        return Ok(report);
    }
    let dir = profile.dir().unwrap_or_default();
    let identity = crate::accounts::identity::identity_in(dir);
    let (state, bound, found) = account_state(profile, identity.as_ref());
    match state {
        AccountState::Matches => {
            // The login is the profile's own: refresh the shadow it is put back from after a drift.
            let _ = shadow::keep(home, profile, env, security, kc);
        }
        AccountState::Drifted => {
            // A /login inside a session lasts only in that session: the profile's own login comes back here.
            let back = shadow::restore(home, profile, env, security, kc);
            if back.is_ok() {
                let was = describe_binding(found.as_ref());
                let own = describe_binding(bound);
                report.lines.push((
                    "warn",
                    format!(
                        "\"{}\" was holding {was} (a /login inside a session, most likely).",
                        profile.name
                    ),
                ));
                report.lines.push((
                    "info",
                    format!("  Put back its own login, {own}. Another account gets a profile of its own."),
                ));
                return Ok(report);
            }
            // Never run as the wrong account: its usage, plan and rotation would all describe someone else.
            let why = back.err().unwrap_or_default();
            let own = describe_binding(bound);
            let was = describe_binding(found.as_ref());
            report.refused = Some((
                format!(
                    "\"{}\" is for {own}, but its login is now {was}, and {why}.",
                    profile.name
                ),
                format!(
                    "`zclaude account login {}` signs it back in as the right one; for {was}, add a profile of its own: `zclaude account add <name>`.",
                    profile.name
                ),
            ));
            return Ok(report);
        }
        AccountState::Unbound => {
            let Some(found) = found else {
                return Ok(report);
            };
            let taken = bound_elsewhere(&others(registry, &profile.name), Some(&found));
            if let Some(taken) = taken {
                report.lines.push((
                    "warn",
                    format!("\"{}\" and \"{taken}\" are signed in to the same account, so they share one quota.", profile.name),
                ));
                report.lines.push((
                    "info",
                    format!("  `zclaude account login {}` and pick the other organisation, or remove one of them.", profile.name),
                ));
                return Ok(report);
            }
            bind_account(registry, home, profile, &found, now)?;
            report.bound = true;
        }
        AccountState::Unknown => {}
    }
    Ok(report)
}

/// Every other Anthropic profile's binding and the login it is holding, for a collision check.
#[must_use]
pub fn others(
    registry: &Registry,
    name: &str,
) -> Vec<(
    String,
    Option<crate::model::registry::Binding>,
    Option<crate::accounts::identity::Identity>,
)> {
    registry
        .sorted()
        .into_iter()
        .filter(|other| other.name != name && other.provider == ProviderId::Anthropic)
        .map(|other| {
            (
                other.name.clone(),
                other.account().cloned(),
                crate::accounts::identity::identity_in(other.dir().unwrap_or_default()),
            )
        })
        .collect()
}

/// The report as the API carries it.
#[must_use]
pub fn to_value(report: &Report) -> Value {
    let mut out = serde_json::json!({ "bound": report.bound });
    if let Some(out) = out.as_object_mut() {
        out.insert(
            "lines".into(),
            Value::Array(
                report
                    .lines
                    .iter()
                    .map(|(level, text)| serde_json::json!({ "level": level, "text": text }))
                    .collect(),
            ),
        );
        if let Some((message, hint)) = &report.refused {
            out.insert(
                "refused".into(),
                serde_json::json!({ "message": message, "hint": hint }),
            );
        }
    }
    out
}
