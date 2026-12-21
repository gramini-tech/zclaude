//! Who is out of contention and why (owner, 21 Dec 2026: "temporarily lock an account which
//! takes it out of contention ... this should work anyway if any account has an expired token
//! or auth expired or errors out/has outage"). A hand lock is the one that changes the
//! ranking: `rank::eligible` refuses the account for every class. The other reasons already
//! keep an account out (a signed-out or expired login, a quarantine, a refusal's sit-out);
//! they are reported here in the same shape, so a client shows one `locked` field per account
//! and one lock button whatever the reason.

use serde_json::{Value, json};

use crate::model::registry::Profile;
use crate::router::machine::AccountState;

/// A hand lock as ranking reads it: when it ends (`None`: never) and what it was for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hold {
    pub until_ms: Option<f64>,
    pub why: Option<String>,
}

impl Hold {
    /// The profile's lock, when it still holds at `now_ms`.
    #[must_use]
    pub fn of(profile: &Profile, now_ms: f64) -> Option<Self> {
        profile
            .lock
            .as_ref()
            .filter(|lock| lock.holds(now_ms))
            .map(|lock| Self {
                until_ms: lock.until_ms(),
                why: lock.why.clone(),
            })
    }

    #[must_use]
    pub fn holds(&self, now_ms: f64) -> bool {
        self.until_ms.is_none_or(|at| at > now_ms)
    }
}

/// What keeps an Anthropic account from taking work other than a hand lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts about one login
pub struct Facts {
    pub signed_out: bool,
    pub refresh_expired: bool,
    /// The access token has run out; the renewal job normally replaces it before that.
    pub access_expired: bool,
    pub drifted: bool,
    pub quarantined: bool,
}

impl Facts {
    /// The login's own problem, as a person reads it; `None` when the login is usable.
    fn auth_why(self) -> Option<&'static str> {
        if self.signed_out {
            Some("signed out")
        } else if self.drifted {
            Some("signed in to the wrong account")
        } else if self.refresh_expired {
            Some("the login has expired")
        } else if self.access_expired {
            Some("the access token has expired")
        } else {
            None
        }
    }
}

impl AccountState {
    #[must_use]
    pub const fn facts(&self) -> Facts {
        Facts {
            signed_out: self.signed_out,
            refresh_expired: self.refresh_expired,
            access_expired: self.access_expired,
            drifted: self.drifted,
            quarantined: self.quarantined,
        }
    }
}

/// An account-wide sit-out after a refusal or an outage: until when, and why.
#[derive(Debug, Clone, Copy)]
pub struct SitOut<'a> {
    pub until_ms: u64,
    pub why: &'a str,
}

/// The `locked` field of an account row: `null` when nothing keeps the account out, else
/// `{until, why, source}` with `source` one of `manual`, `auth`, `quarantine`, `penalty`.
/// A hand lock names the row when others apply too (it is the one the owner can lift).
#[must_use]
pub fn view(hold: Option<&Hold>, facts: Facts, sit_out: Option<SitOut<'_>>, now_ms: f64) -> Value {
    if let Some(hold) = hold.filter(|h| h.holds(now_ms)) {
        return json!({ "until": hold.until_ms.map(crate::model::time::whole_ms), "why": hold.why, "source": "manual" });
    }
    if let Some(why) = facts.auth_why() {
        return json!({ "until": null, "why": why, "source": "auth" });
    }
    if facts.quarantined {
        return json!({ "until": null, "why": "its renewal was refused; sign in again", "source": "quarantine" });
    }
    match sit_out {
        Some(out) => json!({ "until": out.until_ms, "why": out.why, "source": "penalty" }),
        None => Value::Null,
    }
}

#[cfg(test)]
#[path = "locks_tests.rs"]
mod locks_tests;
