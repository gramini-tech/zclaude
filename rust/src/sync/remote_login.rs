//! Signing another machine's Claude accounts in from this one (src/sync/remote-login.js).
//!
//! A Claude login cannot be copied: its refresh token is single-use and rotates, so
//! two machines refreshing one login sign each other out. What is sent instead is a
//! new login, minted here for the other machine alone (see `mint`), checked against
//! the profile's account and organisation, and sealed to the target machine's device
//! key in the vault folder. Nothing of it is kept here. The target's sync round opens
//! it with its device key and installs it as that profile's login, and from then on
//! only the target refreshes it. No token is ever copied between machines.

use std::io::Write as _;

use crate::model::credentials::{credential_account, parse_login};
use crate::model::paths::claude_credential_service;
use crate::model::registry::{Binding, Kind};
use serde_json::{Map, Value, json};

use crate::model::keychain::{self, OwnItem, SystemKeychain};
use crate::sync::crypto::{
    DeviceKey, Grant, Sealed, open, open_from_device, random_bytes, seal, seal_to_device,
};
use crate::sync::drive::{Drive, DriveFile, put};
use crate::sync::error::{Result, SyncError};
use crate::sync::local::Local;

/// A login minted and not installed is deleted after this.
pub const LOGIN_TTL_MS: i64 = 24 * 60 * 60_000;
const LOGIN_PREFIX: &str = "login-";

/// The vault file carrying a login for a machine.
#[must_use]
pub fn login_name(machine: &str, profile: &str) -> String {
    format!("{LOGIN_PREFIX}{machine}-{profile}.json")
}

/// Whose a login is: the account and the organisation, as a profile is bound to them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Owner {
    pub account_uuid: String,
    pub organization_uuid: String,
    pub email: Option<String>,
    pub organization: Option<String>,
}

impl Owner {
    fn said(&self) -> String {
        let parts: Vec<&str> = [self.email.as_deref(), self.organization.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            "another account".to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OwnerError {
    /// The login was minted for an account other than the profile's.
    #[error("this login is {got}, not {want}")]
    Wrong { got: String, want: String },
    #[error("\"{0}\" is not bound to an account yet; sign it in on the machine that has it first")]
    Unbound(String),
}

/// Refuse a login that is not the profile's account: both uuids, because one address holds a
/// company seat and a personal plan that differ only in the organisation.
pub fn check_owner(
    owner: &Owner,
    name: &str,
    want: Option<&Binding>,
) -> std::result::Result<(), OwnerError> {
    let Some(want) = want else {
        return Err(OwnerError::Unbound(name.to_owned()));
    };
    if owner.account_uuid == want.account_uuid && owner.organization_uuid == want.organization_uuid
    {
        return Ok(());
    }
    let wanted = Owner {
        email: want.email.clone(),
        organization: want.organization.clone(),
        ..Owner::default()
    };
    Err(OwnerError::Wrong {
        got: owner.said(),
        want: format!("{name}'s ({})", wanted.said()),
    })
}

/// A login sealed to one machine, ready to put in the vault.
#[derive(Debug, Clone)]
pub struct SealedLogin {
    pub name: String,
    pub text: String,
}

/// Who a login is sealed for and from.
pub struct Route<'a> {
    pub machine: &'a str,
    pub public_key: &'a str,
    pub profile: &'a str,
    pub from: &'a str,
    pub replace: bool,
}

/// A login sealed to one machine: a random key sealed to its device key, and the login
/// encrypted under that key, both bound to the file's name.
pub fn seal_login(blob: &Value, owner: &Owner, route: &Route<'_>, now: i64) -> Result<SealedLogin> {
    let name = login_name(route.machine, route.profile);
    let key = random_bytes::<32>()?;
    let grant = seal_to_device(&key, route.public_key, &name)?;
    // The account goes inside the seal with the login, so the receiver checks it against its own record.
    let inner = json!({
        "blob": blob,
        "owner": { "accountUuid": owner.account_uuid, "organizationUuid": owner.organization_uuid },
    });
    let body = json!({
        "v": 1,
        "machine": route.machine,
        "profile": route.profile,
        "from": route.from,
        "replace": route.replace,
        "at": now,
        "expiresAt": now + LOGIN_TTL_MS,
        "key": { "ephemeral": grant.ephemeral, "sealed": grant.sealed.to_value() },
        "login": seal(&key, inner.to_string().as_bytes(), &name)?.to_value(),
    });
    Ok(SealedLogin {
        name,
        text: body.to_string(),
    })
}

/// Open a sealed login with this machine's device key: the login and whose it is.
pub fn open_login(name: &str, body: &Value, device: &DeviceKey) -> Result<(Value, Owner)> {
    let key = open_from_device(
        &Grant::from_value(body.get("key").unwrap_or(&Value::Null)),
        device,
        name,
    )?;
    let plain = open(&key, &Sealed::from_value(body.get("login")), name)?;
    let inner: Value = serde_json::from_slice(&plain)
        .map_err(|_| SyncError::local(format!("{name} is not a login this zclaude reads")))?;
    let text = |n: &str| {
        inner
            .pointer(&format!("/owner/{n}"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Ok((
        inner.get("blob").cloned().unwrap_or(Value::Null),
        Owner {
            account_uuid: text("accountUuid"),
            organization_uuid: text("organizationUuid"),
            ..Owner::default()
        },
    ))
}

/// Send a login to a machine through the vault folder, replacing one waiting for the same machine and profile.
pub fn send_login(
    drive: &dyn Drive,
    sealed: &SealedLogin,
    files: Option<&[DriveFile]>,
) -> Result<()> {
    let listed;
    let files = if let Some(files) = files {
        files
    } else {
        listed = drive.list()?;
        &listed
    };
    put(drive, files, &sealed.name, &sealed.text)
}

/// What the logins sealed to this machine came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Received {
    pub installed: Vec<String>,
    pub kept: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// What a received login did to a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    Installed,
    OwnLogin,
}

/// On the target, in every sync round: install each login sealed to this machine, and remove what is
/// installed, refused or expired. A login for a profile that has not arrived here yet waits for the
/// round that brings it.
pub fn receive_logins(
    drive: &dyn Drive,
    files: &[DriveFile],
    me: (&str, &[String]),
    device: &DeviceKey,
    now: i64,
    local: &Local<'_>,
) -> Result<Received> {
    let (machine, former) = me;
    let mut out = Received::default();
    for file in files.iter().filter(|f| f.name.starts_with(LOGIN_PREFIX)) {
        let body: Option<Value> = drive
            .read(&file.id)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        let expired = body.as_ref().is_none_or(|b| {
            b.get("expiresAt")
                .and_then(Value::as_i64)
                .is_some_and(|at| at < now)
        });
        let Some(body) = body.filter(|_| !expired) else {
            // Any machine clears an expired or unreadable one: a login should not wait in the vault.
            let _ = drive.remove(&file.id);
            continue;
        };
        let target = body
            .get("machine")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if target != machine && !former.iter().any(|f| f == target) {
            continue;
        }
        let profile = body
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let (blob, owner) = match open_login(&file.name, &body, device) {
            Ok(opened) => opened,
            Err(error) => {
                out.failed
                    .push((profile, format!("it could not be opened here ({error})")));
                let _ = drive.remove(&file.id);
                continue;
            }
        };
        let Some(record) = local.login_target(&profile) else {
            continue;
        };
        // Checked again here, against this machine's own record: a profile never takes another account's login.
        if let Err(error) = check_owner(&owner, &profile, record.account.as_ref()) {
            out.failed
                .push((profile, format!("not installed: {error}")));
            let _ = drive.remove(&file.id);
            continue;
        }
        let replace = body.get("replace").and_then(Value::as_bool) == Some(true);
        match local.write_profile_login(&record.dir, &blob, now, replace) {
            Ok(Installed::Installed) => out.installed.push(profile),
            Ok(Installed::OwnLogin) => out.kept.push(profile),
            Err(error) => out.failed.push((profile, error.to_string())),
        }
        let _ = drive.remove(&file.id);
    }
    Ok(out)
}

/// A profile a login can be installed for.
pub struct LoginTarget {
    pub dir: String,
    pub account: Option<Binding>,
}

impl Local<'_> {
    /// The profile's config directory and account binding, when it is a Claude login profile here.
    #[must_use]
    pub fn login_target(&self, name: &str) -> Option<LoginTarget> {
        let registry = self.registry();
        let profile = registry.get(name)?;
        match &profile.kind {
            Kind::Login { dir, account, .. } => Some(LoginTarget {
                dir: dir.clone(),
                account: account.clone(),
            }),
            Kind::Local { .. } => None,
        }
    }

    /// Write a login as a profile's own, in the store Claude Code reads it from (the Keychain item
    /// named for the profile's directory, or its credentials file). A working login the profile
    /// already holds (one with time left) is kept unless `replace`. The login is never handed over
    /// in `CLAUDE_CODE_OAUTH_TOKEN`, with which Claude Code has deleted the default login's Keychain
    /// item on exit (anthropics/claude-code#37512).
    pub fn write_profile_login(
        &self,
        dir: &str,
        blob: &Value,
        now: i64,
        replace: bool,
    ) -> Result<Installed> {
        let text = blob.to_string();
        let keep = |current: Option<String>| {
            !replace
                && current
                    .as_deref()
                    .and_then(parse_login)
                    .is_some_and(|login| {
                        #[allow(clippy::cast_precision_loss)]
                        login.expires_at_ms.is_some_and(|at| at > now as f64)
                    })
        };
        if cfg!(target_os = "macos") && !self.env.flag("ZCLAUDE_NO_KEYCHAIN") {
            let item = OwnItem::new(&claude_credential_service(Some(dir)))?;
            let account = credential_account(self.env);
            if keep(keychain::read(&SystemKeychain, &item, &account)?) {
                return Ok(Installed::OwnLogin);
            }
            keychain::write(&SystemKeychain, &item, &account, &text)?;
            return Ok(Installed::Installed);
        }
        let path = std::path::Path::new(dir).join(".credentials.json");
        if keep(std::fs::read_to_string(&path).ok()) {
            return Ok(Installed::OwnLogin);
        }
        write_private_file(&path, &format!("{text}\n"))
            .map_err(|e| SyncError::local(format!("could not write {}: {e}", path.display())))?;
        Ok(Installed::Installed)
    }
}

/// The directory (0700) and a plain write of the file (0600), as Node writes a synced login.
fn write_private_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// The fields of the login `claudeAiOauth` a freshly minted login carries (Node's `settle`).
#[must_use]
pub fn login_blob(
    access: &str,
    refresh: &str,
    expires_at: i64,
    scopes: &[String],
    subscription: Option<&str>,
    tier: Option<&str>,
) -> Value {
    let mut oauth = Map::new();
    oauth.insert("accessToken".into(), access.into());
    oauth.insert("refreshToken".into(), refresh.into());
    oauth.insert("expiresAt".into(), expires_at.into());
    oauth.insert("scopes".into(), scopes.into());
    oauth.insert(
        "subscriptionType".into(),
        subscription.map_or(Value::Null, Into::into),
    );
    oauth.insert("rateLimitTier".into(), tier.map_or(Value::Null, Into::into));
    json!({ "claudeAiOauth": oauth })
}

#[cfg(test)]
mod remote_login_tests;
