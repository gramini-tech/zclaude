//! `cdeck account check`: what is wrong with the profiles and the shell. Every
//! profile is read once, and every check is answered from that one read.

use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::{CLAUDE_COMMANDS, Home};
use crate::model::registry::{Profile, Registry};
use crate::providers::ProviderId;
use serde_json::{Value, json};

use crate::accounts::binding::{AccountState, account_state, describe_binding};
use crate::accounts::clock::Now;
use crate::accounts::create::prepare_launch;
use crate::accounts::fsx::exists;
use crate::accounts::list::{Row, rows, same_account_groups};
use crate::accounts::probe::Where;
use crate::accounts::server::{list_models, timeouts};
use crate::accounts::share::detached_shares;

/// One thing wrong, and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub what: String,
    pub fix: Option<String>,
}

impl Problem {
    fn new(what: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            fix: None,
        }
    }

    fn with(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    /// As the API and `--json` carry it.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = json!({ "what": self.what });
        if let Some(fix) = &self.fix
            && let Some(object) = out.as_object_mut()
        {
            object.insert("fix".into(), fix.clone().into());
        }
        out
    }
}

/// What is wrong with one profile, from the read the listing already made of it.
#[must_use]
pub fn check_profile(profile: &Profile, probed: &crate::accounts::probe::Probe) -> Vec<Problem> {
    if profile.provider == ProviderId::Local {
        return check_local(profile);
    }
    let name = &profile.name;
    let Some(dir) = profile.dir() else {
        return check_model_account(profile, probed);
    };
    let mut problems = Vec::new();
    if !exists(std::path::Path::new(dir)) {
        problems.push(
            Problem::new(format!("{dir} is gone")).with(format!(
                "Recreate it with `cdeck account add {name}` after `cdeck account remove {name}`. An empty directory at the same path would reuse the old credential."
            )),
        );
        return problems;
    }
    let detached = detached_shares(dir, profile.share().unwrap_or((true, true)));
    if !detached.is_empty() {
        problems.push(
            Problem::new(format!(
                "{name}: {} stopped being shared (a write replaced the link)",
                detached.join(", ")
            ))
            .with("Run `cdeck account check --fix` to relink after moving the local copy aside."),
        );
    }
    if CLAUDE_COMMANDS.contains(&name.as_str()) {
        problems.push(
            Problem::new(format!(
                "{name}: shares a name with a claude command, so `cdeck {name}` starts the profile"
            ))
            .with("Use `cdeck -- {name}` to reach claude's own command, or rename the profile."),
        );
    }
    match probed.credential {
        Where::File => problems.push(Problem::new(format!(
            "{name}: credentials are in a plaintext file, not the Keychain"
        ))),
        Where::Unknown if probed.service.is_some() => problems.push(Problem::new(format!(
            "{name}: the Keychain could not be read (locked, or running over SSH)"
        ))),
        Where::Unknown => problems.push(
            Problem::new(format!("{name}: the fleet's store does not open here"))
                .with("`cdeck fleet` says why."),
        ),
        _ => {}
    }
    let holds_key = profile
        .scheme()
        .is_some_and(|s| s.kind == crate::providers::AuthKind::MintedKey);
    if holds_key && probed.key.is_none() {
        problems.push(
            Problem::new(format!("{name}: no Z.ai key stored"))
                .with(format!("Run `cdeck account login {name}`.")),
        );
    }
    problems
}

/// `account check` for an account that only serves models: what lets it in is there and can be read.
fn check_model_account(profile: &Profile, probed: &crate::accounts::probe::Probe) -> Vec<Problem> {
    use crate::accounts::probe::SignedIn;
    let name = &profile.name;
    let label = crate::providers::driver(profile.provider).label();
    let what = match profile.scheme().map(|scheme| scheme.kind) {
        Some(crate::providers::AuthKind::SubscriptionOAuth) => format!("not signed in to {label}"),
        _ => format!("no {label} key stored"),
    };
    match probed.signed_in {
        Some(SignedIn::Yes(false)) => vec![
            Problem::new(format!("{name}: {what}"))
                .with(format!("Run `cdeck account login {name}`.")),
        ],
        Some(SignedIn::Unknown(_)) => vec![Problem::new(format!(
            "{name}: the Keychain could not be read (locked, or running over SSH)"
        ))],
        Some(SignedIn::Yes(true)) | None => Vec::new(),
    }
}

/// `account check` for a local server: it still answers, and still serves what it maps.
fn check_local(profile: &Profile) -> Vec<Problem> {
    let Some(server) = profile.server.as_ref() else {
        return Vec::new();
    };
    let (server_url, served_model, network) = (&server.url, &server.model, server.network.as_str());
    match list_models(server_url, &timeouts()) {
        Err(error) => vec![
            Problem::new(format!(
                "{}: {server_url} is not answering ({error})",
                profile.name
            ))
            .with(if network == "vpn" {
                "Is the VPN up?"
            } else {
                "Is the server running?"
            }),
        ],
        Ok(listed) if listed.iter().all(|one| one.id != served_model.id) => vec![
            Problem::new(format!(
                "{}: {server_url} no longer serves {}",
                profile.name, served_model.id
            ))
            .with(format!(
                "`cdeck account remove {}` and add it again for the model it serves now.",
                profile.name
            )),
        ],
        Ok(_) => Vec::new(),
    }
}

/// Two profiles signed in to one account. Legitimate for a moment, but they share
/// a quota, so it is nearly always a sign-in that picked the wrong organisation.
#[must_use]
pub fn check_shared_accounts(rows: &[Row]) -> Vec<Problem> {
    let accounts: Vec<(String, Option<String>, Option<String>)> = rows
        .iter()
        .map(|row| {
            (
                row.profile.name.clone(),
                row.probe
                    .identity
                    .as_ref()
                    .and_then(|i| i.account_uuid.clone()),
                row.probe
                    .identity
                    .as_ref()
                    .and_then(|i| i.organization_uuid.clone()),
            )
        })
        .collect();
    same_account_groups(&accounts)
        .into_iter()
        .map(|names| {
            let last = names.last().cloned().unwrap_or_default();
            Problem::new(format!(
                "{} are signed in to the same account, so they share one quota and report the same usage",
                names.join(" and ")
            ))
            .with(format!(
                "One address can hold two accounts in two organisations. `cdeck account login {last}` and pick the other organisation, or remove the profile you do not need."
            ))
        })
        .collect()
}

/// A profile signed in to an account it is not for. It cannot happen through
/// `cdeck account login`, which undoes such a sign-in; it can still happen from
/// outside: `/logout` inside a session, or a plain `claude` in that directory.
#[must_use]
pub fn check_drift(rows: &[Row]) -> Vec<Problem> {
    rows.iter()
        .filter_map(|row| {
            if row.profile.provider != ProviderId::Anthropic || row.profile.account().is_none() {
                return None;
            }
            let (state, bound, found) = account_state(&row.profile, row.probe.identity.as_ref());
            if state != AccountState::Drifted {
                return None;
            }
            Some(
                Problem::new(format!(
                    "{} is for {} but is signed in as {}",
                    row.profile.name,
                    describe_binding(bound),
                    describe_binding(found.as_ref())
                ))
                .with(format!(
                    "`cdeck account login {}` to sign back in as the right one; another account gets a profile of its own (`cdeck account add <name>`).",
                    row.profile.name
                )),
            )
        })
        .collect()
}

/// Every check, for the whole machine. `environment` are the shell's own problems,
/// which only the caller's process can see.
#[must_use]
pub fn check_all(
    registry: &Registry,
    home: &Home,
    env: &Env,
    security: &impl Security,
    environment: Vec<Problem>,
) -> Vec<Problem> {
    let rows = rows(registry, home, env, security);
    let mut found = environment;
    found.extend(check_shared_accounts(&rows));
    found.extend(check_drift(&rows));
    for row in &rows {
        found.extend(check_profile(&row.profile, &row.probe));
    }
    found
}

/// `--fix`: bring every profile's directory up to date. Answers, per profile,
/// the items that hold local copies and so were left alone.
pub fn fix(registry: &Registry, home: &Home, env: &Env, now: Now) -> Vec<(String, Vec<String>)> {
    let mut left = Vec::new();
    for profile in &registry.profiles {
        // Only a login has a config directory to relink.
        if profile.dir().is_none() {
            continue;
        }
        match prepare_launch(home, env, profile, None, now) {
            Ok(prepared) if !prepared.occupied.is_empty() => {
                left.push((profile.name.clone(), prepared.occupied));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(target: "profile", "check --fix could not prepare {}: {error}", profile.name);
            }
        }
    }
    left
}
