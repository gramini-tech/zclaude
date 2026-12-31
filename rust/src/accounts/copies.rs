//! What Claude Code finds in an account's folder: the token that the fleet goes by, without the
//! refresh token, so that it can neither renew the fleet's sign-in nor end it. A login that a
//! person made in a window (`/login`) lasts as long as the window and never goes to the fleet.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::identity::{block_in, describe_identity, write_identity_block};
use super::oauth::login::Login;
use super::oauth::store as logins;
use super::own_logins::{claude_of, own_login};
use super::paths::config_file_in;
use super::probe::forget_credential;
use crate::fleet::entries;
use crate::model::env::Env;
use crate::model::keychain::Keychain;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::store::write_text_atomic;

/// What an account's folder holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Laid {
    /// The fleet's token.
    Fleets,
    /// The fleet's token, in place of a login that a window had made for itself.
    InPlaceOfItsOwn,
    /// A login of its own still: a window is using it, or it is not taken over yet.
    InUse,
    /// A login of its own: the fleet has none for the account.
    Own,
    Nothing,
}

/// How closely a folder is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// A file that is as it should be is enough.
    Quick,
    /// On a Mac, `/login` keeps what it made in the Keychain, which Claude Code reads first.
    Close,
}

/// The folders of the accounts on this machine.
pub struct Folders<'a, K> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub kc: &'a K,
}

impl<K: Keychain> Folders<'_, K> {
    /// Lay the fleet's token for `profile` in its folder.
    ///
    /// # Errors
    ///
    /// The fleet's store does not open, or the folder was not written; what was there stays.
    pub fn lay(
        &self,
        profile: &Profile,
        look: Look,
        is_in_use: &dyn Fn(&str) -> bool,
    ) -> Result<Laid, String> {
        let Some(dir) = profile.dir() else {
            return Ok(Laid::Nothing);
        };
        let kept = logins::load(self.home, &profile.name)?;
        let is_good = |kept: &(entries::Login, _)| kept.0.ended.is_none();
        let login = kept.filter(is_good).map(|(_, login)| login);
        let wanted = login.as_ref().and_then(for_claude_code);
        let there = std::fs::read_to_string(credentials_in(dir)).ok();
        if look == Look::Quick && wanted.is_some() && there == wanted {
            return Ok(Laid::Fleets);
        }
        let has_its_own = own_login(self.env, self.kc, dir)?.is_some();
        match wanted {
            None if has_its_own => Ok(Laid::Own),
            None => clear(dir, there.is_some()),
            Some(_) if has_its_own && (self.is_left(&profile.name) || is_in_use(&profile.name)) => {
                Ok(Laid::InUse)
            }
            Some(wanted) => {
                self.write(dir, &wanted, login.as_ref())?;
                let instead = if has_its_own {
                    Laid::InPlaceOfItsOwn
                } else {
                    Laid::Fleets
                };
                Ok(instead)
            }
        }
    }

    /// Take over what the accounts' folders had, and lay the fleet's token in each: what was not
    /// done, for the person, and whether one waits for a window to close.
    pub fn keep(
        &self,
        registry: &Registry,
        is_in_use: &dyn Fn(&str) -> bool,
    ) -> (Vec<String>, bool) {
        let left = self.take_over(registry, is_in_use);
        let laid = claude_of(registry).map(|profile| {
            let laid = self.lay(profile, Look::Quick, is_in_use);
            laid.map_err(|why| format!("the login of {}: {why}", profile.name))
        });
        let (laid, not): (Vec<_>, Vec<_>) = laid.partition(Result::is_ok);
        let waits = laid.contains(&Ok(Laid::InUse)) || left == Ok(true);
        let not = not.into_iter().filter_map(Result::err);
        (not.chain(left.err()).collect(), waits)
    }

    fn write(&self, dir: &str, wanted: &str, login: Option<&Login>) -> Result<(), String> {
        // The file first: between the two, Claude Code reads the login that it had.
        write_text_atomic(&credentials_in(dir), wanted, 0o600).map_err(|why| why.to_string())?;
        forget_credential(dir, self.env, self.kc);
        let identity = login.and_then(|login| login.claude.as_ref());
        identity.map_or(Ok(()), |claude| self.name(dir, &claude.identity))
    }

    /// Say in Claude Code's own file whose account it is, where that names another.
    fn name(&self, dir: &str, identity: &Value) -> Result<(), String> {
        let who = |block: Option<&Value>| {
            let who = describe_identity(block)?;
            Some((who.account_uuid, who.organization_uuid))
        };
        if who(block_in(&config_file_in(dir)).as_ref()) == who(Some(identity)) {
            return Ok(());
        }
        let _one = Lock::acquire(&self.home.credentials_lock(), Policy::CREDENTIALS)
            .map_err(|why| why.to_string())?;
        write_identity_block(dir, Some(identity)).map_err(|why| why.to_string())
    }
}

/// The account is signed in to nowhere: neither is its folder.
fn clear(dir: &str, has_file: bool) -> Result<Laid, String> {
    if has_file {
        std::fs::remove_file(credentials_in(dir)).map_err(|why| why.to_string())?;
    }
    Ok(Laid::Nothing)
}

/// What to tell the person whose session starts, where that is not the usual.
#[must_use]
pub fn words(laid: Laid, name: &str) -> Option<String> {
    let again = format!("`cdeck account login {name}`");
    match laid {
        Laid::Fleets | Laid::InUse => None,
        Laid::InPlaceOfItsOwn => Some(format!(
            "The sign-in made inside a window of \"{name}\" ended with it: the account runs on the one that all your machines share. {again} makes a new one for all."
        )),
        Laid::Own => Some(format!(
            "\"{name}\" runs on a login that only this machine has. {again} signs it in for all your machines."
        )),
        Laid::Nothing => Some(format!("\"{name}\" is not signed in: run {again}.")),
    }
}

pub(super) fn credentials_in(dir: &str) -> PathBuf {
    Path::new(dir).join(".credentials.json")
}

/// The login as Claude Code keeps one, without what renews it.
fn for_claude_code(login: &Login) -> Option<String> {
    let claude = login.claude.as_ref()?;
    let scopes = login.scope.as_deref().unwrap_or_default();
    let scopes: Vec<_> = scopes.split_whitespace().collect();
    let text = json!({ "claudeAiOauth": {
        "accessToken": login.access_token,
        "expiresAt": login.expires_at_ms,
        "scopes": scopes,
        "subscriptionType": claude.subscription_type,
        "rateLimitTier": claude.rate_limit_tier,
    }});
    Some(text.to_string())
}

/// By what Claude Code lets itself in with an account's folder, as the folder alone tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The fleet's token, good for now.
    Fleets,
    /// The fleet's token, which has ended and was not replaced.
    Ended,
    /// A login that it can renew itself.
    Own,
}

/// The way in at `now_ms`; `None` where the folder holds no login.
#[must_use]
pub fn way_of(dir: &str, now_ms: i64) -> Option<Way> {
    let text = std::fs::read_to_string(credentials_in(dir)).ok()?;
    let held: Value = serde_json::from_str(&text).ok()?;
    let login = held.get("claudeAiOauth")?;
    let is_own = login
        .get("refreshToken")
        .is_some_and(|token| !token.is_null());
    let until = login.get("expiresAt").and_then(Value::as_i64);
    Some(match until {
        _ if is_own => Way::Own,
        Some(until) if until <= now_ms => Way::Ended,
        _ => Way::Fleets,
    })
}

#[cfg(test)]
#[path = "copies_tests.rs"]
mod tests;
