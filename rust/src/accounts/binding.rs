//! A profile is an account, and an address is not an account. One email can
//! hold two: a company seat and a personal subscription share an address and an
//! `accountUuid`, sit in different organisations, and are metered apart. So a
//! profile records which account it is for, by both uuids, the first time it is
//! signed in; after that the binding is the profile's identity and a sign-in
//! that lands somewhere else is undone rather than accepted.
//!
//! Rolling back is honest only when the old login can actually be put back, so
//! the snapshot is taken first and its success is checked before the rollback
//! is promised.

use std::io;
use std::path::PathBuf;

use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::claude_credential_service;
use crate::model::registry::{Binding, Profile};
use serde_json::Value;

use crate::accounts::identity::{Identity, read_identity_block};
use crate::accounts::paths::credential_file_path;
use crate::accounts::probe::{Where, account_label, read_login};
use crate::model::keychain::{self, Keychain};

/// How a profile's stored login stands against its binding. "Unknown" is never
/// read as "drifted": a signed-out profile has nothing to compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    Unbound,
    Matches,
    Drifted,
    Unknown,
}

impl AccountState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unbound => "unbound",
            Self::Matches => "matches",
            Self::Drifted => "drifted",
            Self::Unknown => "unknown",
        }
    }
}

/// `(state, bound, found)`.
#[must_use]
pub fn account_state<'a>(
    profile: &'a Profile,
    identity: Option<&Identity>,
) -> (AccountState, Option<&'a Binding>, Option<Binding>) {
    let bound = profile.account();
    let found = crate::accounts::identity::binding_of(identity);
    let Some(bound) = bound else {
        return (AccountState::Unbound, None, found);
    };
    match &found {
        None => (AccountState::Unknown, Some(bound), None),
        Some(found) if bound.same_account(found) => {
            (AccountState::Matches, Some(bound), Some(found.clone()))
        }
        Some(_) => (AccountState::Drifted, Some(bound), found),
    }
}

/// Another profile that already means this account, by its binding or by the
/// login it is holding right now. Both count: a profile signed in but never
/// bound is still that account's.
#[must_use]
pub fn bound_elsewhere(
    others: &[(String, Option<Binding>, Option<Identity>)],
    binding: Option<&Binding>,
) -> Option<String> {
    let binding = binding?;
    others
        .iter()
        .find(|(_, account, identity)| {
            account.as_ref().is_some_and(|a| a.same_account(binding))
                || crate::accounts::identity::binding_of(identity.as_ref())
                    .is_some_and(|f| f.same_account(binding))
        })
        .map(|(name, _, _)| name.clone())
}

/// A binding as a person reads it, falling back to the uuid when it has no labels.
#[must_use]
pub fn describe_binding(binding: Option<&Binding>) -> String {
    let Some(binding) = binding else {
        return "an account it has not been signed in to yet".to_owned();
    };
    account_label(Some(&Identity {
        email: binding.email.clone(),
        organization: binding.organization.clone(),
        organization_uuid: Some(binding.organization_uuid.clone()),
        account_uuid: Some(binding.account_uuid.clone()),
        seat: None,
        tier: None,
        organization_tier: None,
    }))
    .unwrap_or_else(|| format!("account {}", first_n(&binding.account_uuid, 8)))
}

fn first_n(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// Everything needed to put a profile's login back exactly as it was. `restorable`
/// is the whole point of the shape: claimed only when the login it would restore
/// has actually been read.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub service: String,
    pub file: PathBuf,
    pub where_: Where,
    pub has_keychain: bool,
    pub credential: Option<String>,
    pub file_text: Option<String>,
    pub identity: Option<Value>,
    pub restorable: bool,
}

/// Take the snapshot, before a sign-in that may have to be undone.
pub fn snapshot_login(
    canonical_dir: &str,
    env: &Env,
    security: &impl Security,
) -> Result<Snapshot, io::Error> {
    let file = credential_file_path(canonical_dir);
    let login = read_login(
        security,
        &crate::model::credentials::Login::Profile {
            canonical_dir: canonical_dir.to_owned(),
        },
        env,
    );
    let identity = read_identity_block(canonical_dir).ok().flatten();
    let file_text = match std::fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok(Snapshot {
        service: claude_credential_service(Some(canonical_dir)),
        file,
        where_: login.where_,
        has_keychain: keychain::claude_uses_keychain(env),
        credential: if login.where_ == Where::Keychain {
            login.secret
        } else {
            None
        },
        file_text,
        identity,
        restorable: login.where_ != Where::Unknown,
    })
}

/// Put back what the snapshot holds. Returns whether every part of it landed; a
/// partial restore is reported rather than counted as success. Only where there
/// is a Keychain to write to.
pub fn restore_login(
    canonical_dir: &str,
    snapshot: &Snapshot,
    env: &Env,
    kc: &impl Keychain,
) -> bool {
    if !snapshot.restorable {
        return false;
    }
    let account = crate::model::credentials::credential_account(env);
    let mut ok = true;
    if snapshot.has_keychain {
        let written = match &snapshot.credential {
            Some(secret) => keychain::OwnItem::new(&snapshot.service)
                .and_then(|item| keychain::write(kc, &item, &account, secret))
                .map_err(|e| e.to_string()),
            None => keychain::OwnItem::new(&snapshot.service)
                .and_then(|item| keychain::remove(kc, &item, &account))
                .map_err(|e| e.to_string())
                .map(|_| ()),
        };
        if let Err(error) = written {
            tracing::error!(target: "profile", "the previous credential could not be put back: {error}");
            ok = false;
        }
    }
    let file = match &snapshot.file_text {
        None => match std::fs::remove_file(&snapshot.file) {
            // There was none and there is none: as it was.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        },
        Some(text) => crate::model::store::write_text_atomic(&snapshot.file, text, 0o600),
    };
    if let Err(error) = file {
        tracing::error!(target: "profile", "the previous credential file could not be put back: {error}");
        ok = false;
    }
    if let Err(error) =
        crate::accounts::identity::write_identity_block(canonical_dir, snapshot.identity.as_ref())
    {
        tracing::error!(target: "profile", "the previous identity could not be put back: {error}");
        ok = false;
    }
    ok
}
