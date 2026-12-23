//! Who is out of contention and why (owner, 21 Dec 2026: "temporarily lock an account which
//! takes it out of contention ... this should work anyway if any account has an expired token
//! or auth expired or errors out/has outage"). A hand lock is the one that changes the
//! ranking: `rank::eligible` refuses the account for every tier. The other reasons already
//! keep an account out (a signed-out or expired login, a quarantine, a refusal's sit-out);
//! they are reported here in the same shape, so a client shows one `locked` field per account
//! and one lock button whatever the reason.

use serde_json::{Value, json};

use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::router::machine::AccountState;

/// What a profile with no login of its own on this machine is told to do. A Claude login
/// never syncs (its refresh token is single-use, so two machines on one lineage sign each
/// other out): each machine signs in for itself, here or through a machine that already has it.
#[must_use]
pub fn sign_in_here(home: &Home, name: &str) -> String {
    let here = format!("`zclaude account login {name}` or the console's sign-in");
    match crate::sync::state::peek(home, &crate::model::router_state::hostname()) {
        Some(record) if record.is_on() => format!(
            "sign in on this machine: {here}, or `zclaude sync login {}` from a signed-in one",
            record.label
        ),
        _ => format!("sign in on this machine: {here}"),
    }
}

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

/// What keeps an Anthropic account from taking work other than a hand lock. `here` is the
/// machine's home and the profile's name, for what a signed-out row says to do.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // independent facts about one login
pub struct Facts<'a> {
    pub signed_out: bool,
    pub refresh_expired: bool,
    /// The access token has run out; the renewal job normally replaces it before that.
    pub access_expired: bool,
    pub drifted: bool,
    pub quarantined: bool,
    pub here: Option<(&'a Home, &'a str)>,
}

impl Facts<'_> {
    /// What only the person can repair, as every client is told it: `wrongAccount`, `signedOut` or
    /// `expired`. An access token that ran out is not one: the renewal replaces it.
    fn sign_in_why(&self) -> Option<&'static str> {
        if self.signed_out {
            Some("signedOut")
        } else if self.drifted {
            Some("wrongAccount")
        } else if self.refresh_expired || self.quarantined {
            Some("expired")
        } else {
            None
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
        if self.signed_out {
            return Some(match self.here {
                Some((home, name)) => sign_in_here(home, name),
                None => "signed out".to_owned(),
            });
        }
        let why = if self.drifted {
            "signed in to the wrong account"
        } else if self.refresh_expired {
            "the login has expired"
        } else if self.access_expired && !self.quarantined {
            // With its renewal refused no new one is coming: that is the thing to say (below).
            "the access token has expired"
        } else {
            return None;
        };
        Some(why.to_owned())
    }
}

impl AccountState {
    /// The account's facts as read on `home`, so a signed-out row can say where to sign in.
    #[must_use]
    pub fn facts_on<'a>(&'a self, home: &'a Home) -> Facts<'a> {
        Facts {
            signed_out: self.signed_out,
            refresh_expired: self.refresh_expired,
            access_expired: self.access_expired,
            drifted: self.drifted,
            quarantined: self.quarantined,
            here: Some((home, &self.name)),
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
    if facts.quarantined {
        return json!({ "until": null, "why": "the login has expired; sign in again", "source": "quarantine" });
    }
    match sit_out {
        Some(out) => json!({ "until": out.until_ms, "why": out.why, "source": "penalty" }),
        None => Value::Null,
    }
}

#[cfg(test)]
#[path = "locks_tests.rs"]
mod locks_tests;
