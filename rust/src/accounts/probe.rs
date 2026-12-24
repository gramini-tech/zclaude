//! Is a profile signed in, and as whom? One read per profile answers it: the
//! identity from the profile's Claude config file (written on login) and the
//! credential itself, read once from the Keychain item, so the same read also
//! says where the login lives. A probe that cannot tell reports "unknown"; it
//! never reports "signed out" on a failure, because a locked Keychain looks
//! exactly like a missing item.

use crate::model::credentials::{Login, Security};
use serde::Serialize;

use crate::model::env::Env;
use crate::model::paths::{Home, claude_credential_service};
use crate::model::registry::Profile;
use crate::providers::AuthKind;

use crate::accounts::identity::{Identity, describe_identity, read_identity_block};
use crate::accounts::store::StoredKey;
use crate::model::keychain;

/// Where a login lives. `Unknown` is the only answer that means a rollback cannot be promised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    Keychain,
    File,
    None,
    Unknown,
}

impl Where {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keychain => "keychain",
            Self::File => "file",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }
}

/// A login read once: where it lives and what it holds. The secret never leaves the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub where_: Where,
    pub secret: Option<String>,
}

/// A Claude login's credential (Node's `readLogin`): where it lives and what it
/// holds. The default login's item is the bare `Claude Code-credentials`, a
/// profile's is derived from its directory; [`crate::model::credentials::Login`] names either.
pub fn read_login(security: &impl Security, login: &Login, env: &Env) -> Found {
    // Where there is no Keychain, or nothing in it, the login is the file's.
    let on_disk = || {
        let there = std::fs::symlink_metadata(login.file()).is_ok();
        Found {
            where_: if there { Where::File } else { Where::None },
            secret: std::fs::read_to_string(login.file()).ok(),
        }
    };
    if !keychain::claude_uses_keychain(env) {
        return on_disk();
    }
    match crate::model::credentials::read_login(security, login, env) {
        Ok(Some(secret)) => Found {
            where_: Where::Keychain,
            secret: Some(secret),
        },
        Ok(None) => on_disk(),
        Err(_) => Found {
            where_: Where::Unknown,
            secret: None,
        },
    }
}

/// How a signed-in account reads in a list: the address, and the organisation when it says something.
#[must_use]
pub fn account_label(identity: Option<&Identity>) -> Option<String> {
    let identity = identity?;
    let email = identity.email.as_deref()?;
    let organization = organization_label(Some(email), identity.organization.as_deref());
    Some(match organization {
        Some(organization) => format!("{email} · {organization}"),
        None => email.to_owned(),
    })
}

fn organization_label(email: Option<&str>, organization: Option<&str>) -> Option<String> {
    let organization = organization?;
    Some(
        match email {
            Some(email) if organization == format!("{email}'s Organization") => "personal",
            _ => organization,
        }
        .to_owned(),
    )
}

/// `true`, `false` or `"unknown"`: whether a profile holds a login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SignedIn {
    Yes(bool),
    Unknown(&'static str),
}

/// Everything one read of a profile says about its login.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub signed_in: Option<SignedIn>,
    pub identity: Option<Identity>,
    pub credential: Where,
    pub service: Option<String>,
    pub secret: Option<String>,
    pub key: Option<StoredKey>,
}

impl Probe {
    /// A local model server has no login at all.
    #[must_use]
    pub fn no_login() -> Self {
        Self {
            signed_in: None,
            identity: None,
            credential: Where::None,
            service: None,
            secret: None,
            key: None,
        }
    }
}

#[must_use]
pub fn signed_in(login: &Found) -> SignedIn {
    // What is stored may be what a sign-out leaves behind: a login with no token in it.
    let blank = login
        .secret
        .as_deref()
        .is_some_and(|text| crate::model::credentials::parse_login(text).is_none());
    match login.where_ {
        _ if blank => SignedIn::Yes(false),
        Where::Unknown => SignedIn::Unknown("unknown"),
        Where::None => SignedIn::Yes(false),
        _ => SignedIn::Yes(true),
    }
}

/// One read of a profile, by what its driver's scheme says it holds: nothing for a provider
/// without a credential; a key, not an account, for one whose credential is a key (its identity
/// is null whatever Anthropic login its directory holds); for an OAuth lineage, the identity
/// block in its config directory and Claude Code's login there.
pub fn probe(
    profile: &Profile,
    home: &Home,
    env: &Env,
    security: &impl Security,
    keychain: &impl keychain::Keychain,
) -> Probe {
    let kind = profile.scheme().map(|scheme| scheme.kind);
    if matches!(kind, None | Some(AuthKind::NoAuth)) {
        return Probe::no_login();
    }
    if matches!(kind, Some(AuthKind::MintedKey | AuthKind::ApiKey)) {
        let key = crate::accounts::store::load_key(home, &profile.name, env, keychain)
            .ok()
            .flatten();
        let credential = key
            .as_ref()
            .map_or(Where::None, |k| match k.source.as_str() {
                "keychain" => Where::Keychain,
                _ => Where::File,
            });
        return Probe {
            signed_in: Some(SignedIn::Yes(key.is_some())),
            identity: None,
            credential,
            service: None,
            secret: None,
            key,
        };
    }
    if kind == Some(AuthKind::SubscriptionOAuth) {
        return signed_in_here(profile, home, env, keychain);
    }
    // The vendor's own command holds its login, and cdeck does not read it.
    let Some(dir) = profile.dir() else {
        return Probe::no_login();
    };
    let block = read_identity_block(dir).ok().flatten();
    let login = read_login(
        security,
        &Login::Profile {
            canonical_dir: dir.to_owned(),
        },
        env,
    );
    Probe {
        signed_in: Some(signed_in(&login)),
        identity: describe_identity(block.as_ref()),
        credential: login.where_,
        service: Some(claude_credential_service(Some(dir))),
        secret: login.secret,
        key: None,
    }
}

/// A sign-in to a subscription that cdeck runs itself (`accounts::oauth`), as it is kept. No token
/// leaves this read.
fn signed_in_here(
    profile: &Profile,
    home: &Home,
    env: &Env,
    keychain: &impl keychain::Keychain,
) -> Probe {
    let root = home.profile_root(&profile.name).unwrap_or_default();
    let (signed_in, credential, account) =
        match crate::accounts::oauth::store::load(&root, env, keychain) {
            Err(_) => (SignedIn::Unknown("unknown"), Where::Unknown, None),
            Ok(None) => (SignedIn::Yes(false), Where::None, None),
            Ok(Some(login)) => {
                let kept = if crate::accounts::oauth::store::file(&root).exists() {
                    Where::File
                } else {
                    Where::Keychain
                };
                (SignedIn::Yes(true), kept, login.account)
            }
        };
    Probe {
        signed_in: Some(signed_in),
        identity: account.map(|email| Identity {
            email: Some(email),
            ..Identity::default()
        }),
        credential,
        service: None,
        secret: None,
        key: None,
    }
}

/// Remove the Keychain item Claude Code created for a config directory, when a
/// profile is deleted, so its login does not outlive it. Returns whether
/// anything was removed; a missing item is not an error. One item per account
/// is the rule, so every copy goes.
pub fn forget_credential(
    canonical_dir: &str,
    env: &Env,
    keychain: &impl keychain::Keychain,
) -> bool {
    if !keychain::claude_uses_keychain(env) {
        return false;
    }
    let service = claude_credential_service(Some(canonical_dir));
    let account = crate::model::credentials::credential_account(env);
    let mut removed = false;
    for _ in 0..10 {
        match keychain::OwnItem::new(&service)
            .and_then(|item| keychain::remove(keychain, &item, &account))
            .map_err(|e| e.to_string())
        {
            Ok(true) => removed = true,
            _ => break,
        }
    }
    removed
}

/// Ask Claude Code itself whether a config directory is signed in (`claude auth
/// status --json`), authoritative but slower. `None` when it could not say.
#[must_use]
pub fn auth_status(bin: &str, canonical_dir: &str) -> Option<serde_json::Value> {
    let output = std::process::Command::new(bin)
        .args(["auth", "status", "--json"])
        .env("CLAUDE_CONFIG_DIR", canonical_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}
