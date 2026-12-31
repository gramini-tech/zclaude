//! Who is out of contention and why (owner, 21 Dec 2026: "temporarily lock an account which
//! takes it out of contention ... this should work anyway if any account has an expired token
//! or auth expired or errors out/has outage"). A hand lock is the one that changes the
//! ranking: `rank::eligible` refuses the account for every tier. The other reasons already
//! keep an account out (a login that is missing or has ended, a refusal's sit-out);
//! they are reported here in the same shape, so a client shows one `locked` field per account
//! and one lock button whatever the reason.

use serde_json::{Value, json};

use crate::accounts::support::how_to_sign_in;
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

/// What keeps the account `name` from taking work other than a hand lock.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    pub name: &'a str,
    /// It has nothing that lets it in.
    pub is_signed_out: bool,
    /// It has a sign-in, which its company has ended.
    pub is_ended: bool,
}

impl Facts<'_> {
    /// What only the person can repair, as every client is told it: `signedOut` or `expired`.
    const fn sign_in_why(&self) -> Option<&'static str> {
        match (self.is_ended, self.is_signed_out) {
            (true, _) => Some("expired"),
            (false, true) => Some("signedOut"),
            (false, false) => None,
        }
    }

    /// The `signIn` field of an account or profile row: `null`, or `{why, as}` with the account to
    /// sign in as (`null` for a profile that never had one).
    #[must_use]
    pub fn sign_in(&self, account: Option<&str>) -> Value {
        self.sign_in_why()
            .map_or(Value::Null, |why| json!({ "why": why, "as": account }))
    }

    /// The login's own problem, as a person reads it, with what fixes it; `None` when the login is usable.
    fn auth_why(&self) -> Option<String> {
        let how = how_to_sign_in(self.name);
        let said = match self.sign_in_why()? {
            "expired" => format!("its login has ended; {how}"),
            _ => how,
        };
        Some(said)
    }
}

impl AccountState {
    #[must_use]
    pub fn facts(&self) -> Facts<'_> {
        Facts {
            name: &self.name,
            is_signed_out: self.signed_out,
            is_ended: self.is_ended,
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
/// `{until, why, source}` with `source` one of `manual`, `auth`, `penalty`.
/// A hand lock names the row when others apply too (it is the one the owner can lift).
#[must_use]
pub fn view(
    hold: Option<&Hold>,
    facts: Facts<'_>,
    sit_out: Option<SitOut<'_>>,
    now_ms: f64,
) -> Value {
    if let Some(hold) = hold.filter(|h| h.holds(now_ms)) {
        return json!({ "until": hold.until_ms.map(crate::model::time::whole_ms), "why": hold.why, "source": "manual" });
    }
    if let Some(why) = facts.auth_why() {
        return json!({ "until": null, "why": why, "source": "auth" });
    }
    match sit_out {
        Some(out) => json!({ "until": out.until_ms, "why": out.why, "source": "penalty" }),
        None => Value::Null,
    }
}

#[cfg(test)]
#[path = "locks_tests.rs"]
mod locks_tests;
