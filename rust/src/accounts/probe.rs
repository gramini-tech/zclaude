//! Is a profile signed in, and as whom? One read of the fleet's store answers it. A probe that
//! cannot tell reports "unknown"; it never reports "signed out" on a failure. The default login is
//! Claude Code's own and is read where that keeps it.

use crate::model::credentials::{Login, Security};
use serde::Serialize;

use crate::model::env::Env;
use crate::model::paths::{Home, claude_credential_service};
use crate::model::registry::Profile;
use crate::model::time::now_ms;
use crate::providers::AuthKind;

use crate::accounts::identity::{Identity, describe_identity};
use crate::accounts::store::ApiKey;
use crate::fleet::entries;
use crate::model::keychain;

/// Where a login lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    Keychain,
    File,
    /// The fleet's, which all its machines have.
    Store,
    None,
    Unknown,
}

impl Where {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keychain => "keychain",
            Self::File => "file",
            Self::Store => "store",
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

/// The credential of one of Claude Code's own logins: where it lives and what it holds. The default
/// login's item is the bare `Claude Code-credentials`, the one for a config directory is derived
/// from its path; [`crate::model::credentials::Login`] names either.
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

/// How long before a sign-in ends its person is told. Anthropic's may end up to three days before the
/// day that it names, and no renewal puts that off.
const SOON_MS: i64 = 4 * 86_400_000;

/// Whether a sign-in that ends at `at` is made again now rather than later.
#[must_use]
pub const fn ends_soon(at: i64, now: i64) -> bool {
    at - now < SOON_MS
}

/// Everything one read of a profile says about its login.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub signed_in: Option<SignedIn>,
    pub identity: Option<Identity>,
    pub credential: Where,
    pub key: Option<ApiKey>,
    /// Its company has ended the sign-in that is kept.
    pub is_ended: bool,
    /// When the sign-in ends by itself, where the company says.
    pub ends_at_ms: Option<i64>,
}

impl Probe {
    /// A local model server has no login at all.
    #[must_use]
    pub fn no_login() -> Self {
        Self {
            signed_in: None,
            identity: None,
            credential: Where::None,
            key: None,
            is_ended: false,
            ends_at_ms: None,
        }
    }

    /// Whether the person should sign in again now, before it ends.
    #[must_use]
    pub fn ends_soon(&self) -> bool {
        self.ends_at_ms.is_some_and(|at| ends_soon(at, now_ms()))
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
/// without a credential; a key, not an account, for one whose credential is a key; else the sign-in
/// and whose it is.
#[must_use]
pub fn probe(profile: &Profile, home: &Home) -> Probe {
    match profile.scheme().map(|scheme| scheme.kind) {
        Some(AuthKind::MintedKey | AuthKind::ApiKey) => of_key(profile, home),
        Some(AuthKind::SubscriptionOAuth) => of_sign_in(profile, home),
        // The vendor's own command holds its login, and cdeck does not read it.
        Some(AuthKind::VendorProgram | AuthKind::NoAuth) | None => Probe::no_login(),
    }
}

fn of_key(profile: &Profile, home: &Home) -> Probe {
    let key = crate::accounts::store::load_key(home, &profile.name);
    let (signed_in, credential) = found(key.as_ref().map(Option::is_some));
    Probe {
        signed_in: Some(signed_in),
        credential,
        key: key.ok().flatten(),
        ..Probe::no_login()
    }
}

/// What the store says of a credential: whether it has one, or that it does not open.
fn found(is_there: Result<bool, &String>) -> (SignedIn, Where) {
    match is_there {
        Err(_) => (SignedIn::Unknown("unknown"), Where::Unknown),
        Ok(false) => (SignedIn::Yes(false), Where::None),
        Ok(true) => (SignedIn::Yes(true), Where::Store),
    }
}

/// A sign-in, as it is kept. No token leaves this read. One that its company has ended is none.
fn of_sign_in(profile: &Profile, home: &Home) -> Probe {
    let kept = crate::accounts::oauth::store::load(home, &profile.name);
    let has_ended = |kept: &(entries::Login, _)| kept.0.ended.is_some();
    let is_there = kept.as_ref().map(|kept| {
        let kept = kept.as_ref();
        kept.is_some_and(|kept| !has_ended(kept))
    });
    let (signed_in, credential) = found(is_there);
    let kept = kept.ok().flatten();
    Probe {
        signed_in: Some(signed_in),
        credential,
        is_ended: kept.as_ref().is_some_and(has_ended),
        ends_at_ms: kept.as_ref().and_then(|(_, login)| login.ends_at_ms),
        identity: kept.and_then(|(_, login)| whose(login)),
        key: None,
    }
}

fn whose(login: crate::accounts::oauth::login::Login) -> Option<Identity> {
    match login.claude {
        Some(claude) => describe_identity(Some(&claude.identity)),
        None => login.account.map(|email| Identity {
            email: Some(email),
            ..Identity::default()
        }),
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
