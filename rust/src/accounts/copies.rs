//! What Claude Code finds in an account's folder: the token that the fleet goes by, without the
//! refresh token, so that it can neither renew the fleet's sign-in nor end it. A login that a
//! person made in a window (`/login`) lasts as long as the window and never goes to the fleet.
//! Where it lies in the folder is for [`super::places`].

use serde_json::{Value, json};

use super::identity::{block_in, describe_identity, write_identity_block};
use super::oauth::login::Login;
use super::oauth::store as logins;
use super::own_logins::claude_of;
use super::paths::config_file_in;
use super::places::{LOGIN, Places, Reached, credentials_in};
use crate::model::env::Env;
use crate::model::keychain::Keychain;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};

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
    /// The daemon's, again and again: a file that says all is as it should be is enough.
    Quick,
    /// Before a Claude Code starts: on a Mac the Keychain is asked too, where `/login` keeps what
    /// it made.
    Close,
}

/// The folders of the accounts on this machine.
pub struct Folders<'a, K> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub kc: &'a K,
}

impl<K: Keychain> Folders<'_, K> {
    pub(super) fn places<'b>(&'b self, dir: &'b str) -> Places<'b, K> {
        Places {
            dir,
            env: self.env,
            kc: self.kc,
        }
    }

    /// Lay the fleet's token for `profile` in its folder.
    ///
    /// # Errors
    ///
    /// The fleet's store does not open, or a place was not written; what was there stays.
    pub fn lay(
        &self,
        profile: &Profile,
        look: Look,
        is_in_use: &dyn Fn(&str) -> bool,
    ) -> Result<Laid, String> {
        let Some(dir) = profile.dir() else {
            return Ok(Laid::Nothing);
        };
        let wanted = self.wanted(&profile.name)?;
        let places = self.places(dir);
        let is_there = |wanted: &Wanted| look == Look::Quick && places.have(&wanted.login);
        if wanted.as_ref().is_some_and(is_there) {
            return Ok(Laid::Fleets);
        }
        let has_its_own = places.has_its_own().map_err(|why| why.to_string())?;
        match wanted {
            None if has_its_own => Ok(Laid::Own),
            // The account is signed in to nowhere: neither is its folder.
            None => places.lay(None).map(|_| Laid::Nothing),
            Some(_) if has_its_own && (self.is_left(&profile.name) || is_in_use(&profile.name)) => {
                Ok(Laid::InUse)
            }
            Some(wanted) => {
                self.write(&places, &wanted, look)?;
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

    /// What the folder of `name` should hold; `None` while the fleet has no good login for it.
    fn wanted(&self, name: &str) -> Result<Option<Wanted>, String> {
        let kept = logins::load(self.home, name)?;
        let good = kept.filter(|(entry, _)| entry.ended.is_none());
        Ok(good.and_then(|(_, login)| for_claude_code(login)))
    }

    fn write(&self, places: &Places<'_, K>, wanted: &Wanted, look: Look) -> Result<(), String> {
        let reached = places.lay(Some(&wanted.login))?;
        self.name(places.dir, &wanted.identity)?;
        // A Claude Code started from here is shut out as well and reads the file. Windows that the
        // daemon keeps signed in may not be.
        if (reached, look) == (Reached::File, Look::Quick) {
            return Err("the Keychain is shut, so open windows may have to sign in again".into());
        }
        Ok(())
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

/// What an account's folder should hold.
struct Wanted {
    /// The login as Claude Code keeps one, without what renews it.
    login: Value,
    /// Whose it is.
    identity: Value,
}

fn for_claude_code(login: Login) -> Option<Wanted> {
    let claude = login.claude?;
    let scopes = login.scope.as_deref().unwrap_or_default();
    let scopes: Vec<_> = scopes.split_whitespace().collect();
    let login = json!({
        "accessToken": login.access_token,
        "expiresAt": login.expires_at_ms,
        "scopes": scopes,
        "subscriptionType": claude.subscription_type,
        "rateLimitTier": claude.rate_limit_tier,
    });
    Some(Wanted {
        login,
        identity: claude.identity,
    })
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
    let login = held.get(LOGIN)?;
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
