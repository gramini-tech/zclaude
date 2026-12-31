//! The logins that Claude Code had in the accounts' folders before the fleet had one for each. Each
//! is taken over once, when no window uses it: the fleet gets it where it never had a sign-in for
//! the account, and the old one is set aside, sealed to this machine.

use serde_json::{Value, json};

use super::copies::{Folders, credentials_in};
use super::identity::block_in;
use super::oauth::claude;
use super::oauth_flow::keep_alone;
use super::paths::config_file_in;
use super::store::{patch_state, read_state};
use crate::fleet::age;
use crate::fleet::entries::Kind;
use crate::fleet::keys::Keys;
use crate::fleet::store::Store;
use crate::model::credentials::{credential_account, default_login, parse_login};
use crate::model::env::Env;
use crate::model::keychain::{self, Keychain, OwnItem};
use crate::model::paths::claude_credential_service;
use crate::model::registry::{Profile, Registry};
use crate::model::store::write_private;
use crate::providers::ProviderId;

/// The field of `state.json` with the accounts whose login is still to be taken over.
const LEFT: &str = "ownLogins";

/// The accounts that may have such a login, as `state.json` keeps them.
#[must_use]
pub fn of(registry: &Registry) -> (&'static str, Value) {
    let names: Vec<_> = claude_of(registry).map(|p| &p.name).collect();
    (LEFT, json!(names))
}

/// The accounts in whose folders Claude Code looks for a login.
pub(super) fn claude_of(registry: &Registry) -> impl Iterator<Item = &Profile> {
    let profiles = registry.profiles.iter();
    profiles.filter(|p| p.provider == ProviderId::Anthropic && p.dir().is_some())
}

fn said(why: impl std::fmt::Display) -> String {
    why.to_string()
}

/// The login that the folder `dir` has by itself: one that can be renewed.
///
/// # Errors
///
/// The Keychain shuts this program out.
pub(super) fn own_login(
    env: &Env,
    kc: &impl Keychain,
    dir: &str,
) -> Result<Option<String>, String> {
    let is_whole = |text: &String| parse_login(text).is_some_and(|l| l.refresh_token.is_some());
    let kept = in_keychain(env, kc, dir)?.filter(is_whole);
    let in_file = || std::fs::read_to_string(credentials_in(dir)).ok();
    Ok(kept.or_else(|| in_file().filter(is_whole)))
}

fn in_keychain(env: &Env, kc: &impl Keychain, dir: &str) -> Result<Option<String>, String> {
    if !keychain::claude_uses_keychain(env) {
        return Ok(None);
    }
    let service = claude_credential_service(Some(dir));
    let item = OwnItem::new(&service).map_err(said)?;
    keychain::read(kc, &item, &credential_account(env)).map_err(said)
}

impl<K: Keychain> Folders<'_, K> {
    /// The accounts whose login is still to be taken over; `None` before anybody looked.
    fn left(&self) -> Option<Vec<String>> {
        let left = read_state(self.home).get(LEFT)?.clone();
        serde_json::from_value(left).ok()
    }

    /// Whether the login of its own that `name` may have is still to be taken over.
    pub(super) fn is_left(&self, name: &str) -> bool {
        self.left()
            .is_none_or(|left| left.iter().any(|one| one == name))
    }

    /// Take over those that no window uses. Whether some are left.
    ///
    /// # Errors
    ///
    /// The Keychain or the store does not open, or nothing could be written: it is tried again.
    pub fn take_over(
        &self,
        registry: &Registry,
        is_in_use: &dyn Fn(&str) -> bool,
    ) -> Result<bool, String> {
        let Some(left) = self.left() else {
            return Ok(true);
        };
        let mut stay = Vec::new();
        for name in &left {
            let profile = registry.get(name);
            let is_done = profile.map_or(Ok(true), |profile| self.take(profile, is_in_use))?;
            if !is_done {
                stay.push(name);
            }
        }
        if stay.len() < left.len() {
            patch_state(self.home, &json!({ LEFT: stay })).map_err(said)?;
        }
        Ok(!stay.is_empty())
    }

    /// Whether nothing is left to do for `profile`.
    fn take(&self, profile: &Profile, is_in_use: &dyn Fn(&str) -> bool) -> Result<bool, String> {
        let dir = profile.dir().unwrap_or_default();
        let Some(own) = own_login(self.env, self.kc, dir)? else {
            return Ok(true);
        };
        if is_in_use(&profile.name) {
            return Ok(false);
        }
        self.hand_over(&profile.name, dir, &own)?;
        Ok(true)
    }

    /// Set `own` aside, and give it to the fleet where it is nobody else's.
    fn hand_over(&self, name: &str, dir: &str, own: &str) -> Result<(), String> {
        self.set_aside(name, own)?;
        if self.is_known(name)? || self.is_the_default(own)? {
            return Ok(());
        }
        let block = block_in(&config_file_in(dir));
        if let Some(login) = claude::from_claude_code(own, block) {
            let kept = keep_alone(self.home, name, &login)?;
            tracing::info!(profile = %name, taken = ?kept.get("ok"), "its own login is the fleet's now");
        }
        Ok(())
    }

    /// Whether the fleet has, or had, a sign-in for the account.
    fn is_known(&self, name: &str) -> Result<bool, String> {
        let store = Store::of(self.home).map_err(said)?;
        let held = store.held().map_err(said)?;
        Ok(held.entries.0.contains_key(&Kind::Login.of(name)))
    }

    /// Whether it is the login of `~/.claude` too, which stays its own: renewed here, it would end
    /// there.
    fn is_the_default(&self, own: &str) -> Result<bool, String> {
        let default = default_login(self.env).map_err(said)?;
        let own = parse_login(own).and_then(|own| own.refresh_token);
        Ok(default.is_some_and(|default| default.refresh_token == own))
    }

    fn set_aside(&self, name: &str, own: &str) -> Result<(), String> {
        let keys = Keys::of(self.home).map_err(said)?;
        let sealed = age::seal(own.as_bytes(), &[keys.public]);
        let sealed = sealed.ok_or("the old login could not be sealed")?;
        let at = self.home.root().join("before-fleet");
        let at = at.join(format!("{name}.age"));
        write_private(&at, &sealed).map_err(said)
    }
}

#[cfg(test)]
#[path = "own_logins_tests.rs"]
mod tests;
