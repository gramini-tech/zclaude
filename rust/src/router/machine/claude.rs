//! The Claude accounts of this machine: what ranking needs of each, and the token each goes by. The
//! login is the fleet's, read from its store; nothing here reads one of Claude Code's own.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use super::{AccountState, Machine, Pass, billing_of, overage_of, windows_of};
use crate::accounts::binding::is_for;
use crate::accounts::oauth::login::Login;
use crate::accounts::oauth::store as logins;
use crate::model::pool::in_place;
use crate::model::registry::Profile;
use crate::model::time::now_ms;
use crate::providers::ProviderId;
use crate::router::locks::Hold;

/// A token this close to its end is asked for anew.
const TOKEN_MARGIN_MS: i64 = 60_000;

/// Each account's token and when it ends, as it was last read: a routed turn reads memory.
#[derive(Default)]
pub(super) struct Tokens(Mutex<HashMap<String, (String, Option<i64>)>>);

impl Tokens {
    /// What `profile` goes by now; none where it has no login.
    pub(super) fn keep(&self, profile: &str, login: Option<&Login>) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match login {
            Some(login) => {
                let token = (login.access_token.clone(), login.expires_at_ms);
                held.insert(profile.to_owned(), token);
            }
            None => {
                held.remove(profile);
            }
        }
    }

    /// Nothing is kept of a profile that `is_here` does not know.
    pub(super) fn only(&self, is_here: &dyn Fn(&str) -> bool) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|profile, _| is_here(profile));
    }

    fn good(&self, profile: &str) -> Option<String> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let until = now_ms() + TOKEN_MARGIN_MS;
        let token = held.get(profile);
        let token = token.filter(|(_, ends)| ends.is_none_or(|at| at > until));
        token.map(|(token, _)| token.clone())
    }

    /// Whether `sent` is what `profile` goes by.
    pub(super) fn is(&self, profile: &str, sent: Option<&str>) -> bool {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let token = held.get(profile).map(|(token, _)| token.as_str());
        token.is_some() && token == sent
    }
}

impl Machine {
    /// The token that the Claude account `profile` goes by: from memory, else from the store,
    /// where one at its end is renewed first (blocking then, off the runtime's workers).
    pub(super) fn token_of(&self, profile: &str) -> Result<String, String> {
        if let Some(token) = self.tokens.good(profile) {
            return Ok(token);
        }
        let login = in_place(|| {
            let registry = self.registry();
            let record = Self::profile_of(&registry, ProviderId::Anthropic, Some(profile))?;
            self.keeper().login(&record.name)
        })?;
        self.tokens.keep(profile, Some(&login));
        Ok(login.access_token)
    }

    /// A Claude account as ranking needs it. A store that does not open signs nobody out.
    pub(super) fn claude_account(&self, profile: &Profile, pass: &Pass) -> AccountState {
        let held = logins::load(&self.home, &profile.name);
        let is_none = matches!(held, Ok(None));
        let held = held.ok().flatten();
        let is_ended = held.as_ref().is_some_and(|(held, _)| held.ended.is_some());
        let login = held.map(|(_, login)| login).filter(|_| !is_ended);
        self.tokens.keep(&profile.name, login.as_ref());
        let plan = login.and_then(|login| login.claude);
        let tier = plan.as_ref().and_then(|c| c.rate_limit_tier.as_deref());
        let kind = plan.as_ref().and_then(|c| c.subscription_type.as_deref());
        let key = crate::accounts::list::usage_key(profile);
        let entry = pass.usage.accounts.get(&key);
        let (windows_per_week, burn) = self.learned(&key);
        AccountState {
            name: profile.name.clone(),
            provider: ProviderId::Anthropic,
            account_uuid: profile.account().map(|bound| bound.account_uuid.clone()),
            billing: billing_of(tier, kind),
            overage: overage_of(entry, &pass.settings),
            serves: None,
            // Not by a refusal of the usage endpoint: that limits a person's calls while the login
            // serves requests (21 Dec 2026).
            signed_out: is_none || is_ended,
            is_ended,
            locked: Hold::of(profile, pass.now),
            own: is_for(profile),
            windows_per_week,
            burn,
            windows: windows_of(entry),
            sessions: pass.sessions_on(&key),
        }
    }

    fn learned(&self, key: &str) -> (Option<f64>, Option<f64>) {
        let pace = self.pace.lock().unwrap_or_else(PoisonError::into_inner);
        (pace.windows_per_week(key), pace.burn(key))
    }
}

impl AccountState {
    /// Its windows as the pages show them.
    #[must_use]
    pub fn window_views(&self) -> Vec<Value> {
        self.windows.iter().map(super::window_view).collect()
    }
}
