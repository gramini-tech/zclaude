//! A shadow copy of each profile's last login known to be its own account, put
//! back when the profile is found holding another one. `/login` inside a session
//! cannot be intercepted, and that account then lasts only as long as the
//! session: the next time the profile is started, a login that is not the
//! profile's account is replaced by the shadow. A profile is one account for its
//! whole life (owner, 20 Dec 2026).
//!
//! The shadow is the snapshot a refused sign-in is rolled back from. It is kept
//! in the machine's secure store, a `zclaude-shadow-*` item (`model::keychain`), or,
//! where there is none, a 0600 file in `<home>/shadow`. It is written only while the login
//! matches the profile's account, and again whenever that login changes.

use std::io;
use std::path::PathBuf;

use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::providers::ProviderId;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounts::binding::Snapshot;
use crate::accounts::identity::{binding_of, describe_identity};
use crate::model::keychain::{self, Keychain};

/// Eight hex characters of the profile's directory: a rename keeps its shadow.
#[must_use]
pub fn tag(canonical_dir: &str) -> String {
    let digest = Sha256::digest(canonical_dir.as_bytes());
    crate::model::paths::hex(digest.get(..4).unwrap_or_default())
}

#[must_use]
pub fn service(canonical_dir: &str) -> String {
    format!("zclaude-shadow-{}", tag(canonical_dir))
}

#[must_use]
pub fn file(home: &Home, canonical_dir: &str) -> PathBuf {
    home.root()
        .join("shadow")
        .join(format!("{}.json", tag(canonical_dir)))
}

/// Whether a snapshot's identity is the profile's bound account.
fn is_own(profile: &Profile, identity: Option<&Value>) -> bool {
    profile.account().is_some_and(|bound| {
        binding_of(describe_identity(identity).as_ref())
            .is_some_and(|found| bound.same_account(&found))
    })
}

/// The shadow's text: the secure store first, then the file a run without a store wrote.
fn read_shadow(home: &Home, canonical_dir: &str, env: &Env, kc: &impl Keychain) -> Option<Value> {
    let from_store = || {
        keychain::available(env).then(|| {
            keychain::OwnItem::new(&service(canonical_dir))
                .and_then(|item| {
                    keychain::read(
                        kc,
                        &item,
                        &crate::model::credentials::credential_account(env),
                    )
                })
                .ok()
                .flatten()
        })?
    };
    let text = from_store().or_else(|| std::fs::read_to_string(file(home, canonical_dir)).ok())?;
    serde_json::from_str(&text).ok()
}

fn write_shadow(
    home: &Home,
    canonical_dir: &str,
    text: &str,
    env: &Env,
    kc: &impl Keychain,
) -> Result<(), io::Error> {
    if keychain::available(env) {
        // The store is the shadow's one home from now on: the file goes.
        keychain::OwnItem::new(&service(canonical_dir))
            .and_then(|item| {
                keychain::write(
                    kc,
                    &item,
                    &crate::model::credentials::credential_account(env),
                    text,
                )
            })
            .map_err(|e| e.to_string())
            .map_err(io::Error::other)?;
        let _ = std::fs::remove_file(file(home, canonical_dir));
        Ok(())
    } else {
        crate::model::store::write_text_atomic(&file(home, canonical_dir), text, 0o600)
    }
}

fn kept_json(snapshot: &Snapshot) -> String {
    serde_json::to_string(&json!({
        "credential": snapshot.credential,
        "fileText": snapshot.file_text,
        "identity": snapshot.identity,
    }))
    .unwrap_or_default()
}

/// Whether the snapshot is of this profile's own account and holds something worth keeping.
#[must_use]
pub fn snapshot_is_own(profile: &Profile, snapshot: &Snapshot) -> bool {
    snapshot.restorable
        && (snapshot.credential.is_some() || snapshot.file_text.is_some())
        && is_own(profile, snapshot.identity.as_ref())
}

/// What the ranking and the launcher call `keepShadow`: written when the login
/// differs from the one kept, left alone when it is the same, never written from
/// another account's login. Answers `saved`, `current` or `skipped`.
pub fn keep(
    home: &Home,
    profile: &Profile,
    env: &Env,
    security: &impl Security,
    kc: &impl Keychain,
) -> Result<&'static str, io::Error> {
    if profile.provider != ProviderId::Anthropic {
        return Ok("skipped");
    }
    let dir = profile.dir().unwrap_or_default();
    let snapshot = crate::accounts::binding::snapshot_login(dir, env, security)?;
    if !snapshot_is_own(profile, &snapshot) {
        return Ok("skipped");
    }
    let kept = kept_json(&snapshot);
    let before = read_shadow(home, dir, env, kc);
    if before
        .as_ref()
        .and_then(|b| serde_json::to_string(b).ok())
        .is_some_and(|text| text == kept)
    {
        return Ok("current");
    }
    write_shadow(home, dir, &kept, env, kc)?;
    tracing::info!(target: "profile", "shadow login kept; name = {}", profile.name);
    Ok("saved")
}

/// Whether a kept login still works, as far as can be told without spending it: its access token
/// has time left, and the renewal has not found its refresh token dead. A refresh token works once,
/// so a copy is only as good as the moment it was made.
fn works(home: &Home, profile: &Profile, kept: &Value, now_ms: f64) -> bool {
    let text = |field: &str| kept.get(field).and_then(Value::as_str);
    let Some(login) = text("credential")
        .or_else(|| text("fileText"))
        .and_then(crate::model::credentials::parse_login)
    else {
        return false;
    };
    !login.access_token.is_empty()
        && !login.needs_refresh(now_ms)
        && !crate::model::renew_state::RenewState::read(home)
            .is_quarantined(&profile.name, login.lineage().as_deref())
}

/// Whether a session zclaude started is running on the profile.
fn in_use(home: &Home, profile: &Profile) -> bool {
    let records: Vec<_> = crate::model::sessions::read_sessions(home)
        .into_iter()
        .filter(|record| record.profile == profile.name)
        .collect();
    crate::model::sessions::running(&records).contains(&true)
}

/// Put the shadow back over a login that is not the profile's account. Only a shadow of the
/// profile's own account that still works is written back, and never under a running session: a
/// person who signs in there has just said which login they want, and on 23 Dec 2026 a dead copy put
/// back at every start signed them out again and again. Answers why it did not.
pub fn restore(
    home: &Home,
    profile: &Profile,
    env: &Env,
    security: &impl Security,
    kc: &impl Keychain,
    now_ms: f64,
) -> Result<(), &'static str> {
    let dir = profile.dir().ok_or("no copy of its own login was kept")?;
    if in_use(home, profile) {
        return Err("a session is using this one");
    }
    let Some(kept) = read_shadow(home, dir, env, kc) else {
        return Err("no copy of its own login was kept");
    };
    if !is_own(profile, kept.get("identity")) {
        return Err("the copy kept is not its account's");
    }
    if !works(home, profile, &kept, now_ms) {
        return Err("the copy kept of its own login no longer works");
    }
    let mut current = crate::accounts::binding::snapshot_login(dir, env, security)
        .map_err(|_| "the copy could not be written back")?;
    current.credential = kept
        .get("credential")
        .and_then(Value::as_str)
        .map(str::to_owned);
    current.file_text = kept
        .get("fileText")
        .and_then(Value::as_str)
        .map(str::to_owned);
    current.identity = kept.get("identity").cloned();
    current.restorable = true;
    if crate::accounts::binding::restore_login(dir, &current, env, kc) {
        Ok(())
    } else {
        Err("the copy could not be written back")
    }
}

/// Delete a profile's shadow, when the profile or its login goes.
pub fn forget(home: &Home, canonical_dir: &str, env: &Env, kc: &impl Keychain) {
    if keychain::available(env) {
        let _ = keychain::OwnItem::new(&service(canonical_dir))
            .and_then(|item| {
                keychain::remove(
                    kc,
                    &item,
                    &crate::model::credentials::credential_account(env),
                )
            })
            .map_err(|e| e.to_string());
    }
    let _ = std::fs::remove_file(file(home, canonical_dir));
}

/// The shadow's text as Node writes it (Node's `JSON.stringify(kept)`).
#[must_use]
pub fn kept_text(snapshot: &Snapshot) -> String {
    kept_json(snapshot)
}
