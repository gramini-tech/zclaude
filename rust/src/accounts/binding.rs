//! A profile is an account, and an address is not an account. One email can hold two: a company
//! seat and a personal subscription share an address and an `accountUuid`, sit in different
//! organisations, and are metered apart. So a profile records which account it is for the first
//! time it is signed in, a Claude account by both ids and any other by its name at its provider.
//! A sign-in that lands somewhere else is not kept.

use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::accounts::identity::{Identity, binding_of, describe_identity};
use crate::accounts::oauth::login::Login;
use crate::accounts::probe::account_label;
use crate::model::registry::{Binding, Profile, Registry};

/// How much of an id names an account that has no address.
const SHORT_ID: usize = 8;

/// The account that a sign-in landed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landed {
    /// A Claude account, by its two ids.
    Bound(Binding),
    /// Any other, by its name at its provider.
    Named { identity: String, who: String },
    /// Its company does not say.
    Unsaid,
}

/// Why a sign-in is not kept, and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub why: String,
    pub fix: String,
}

impl Landed {
    /// The account that `login` of `profile` is on.
    #[must_use]
    pub fn of(profile: &Profile, login: &Login) -> Self {
        let claude = login.claude.as_ref();
        let bound = claude.and_then(|claude| {
            let identity = describe_identity(Some(&claude.identity));
            binding_of(identity.as_ref())
        });
        let named = || {
            let who = login.account.clone()?;
            let identity = format!("{}:{}", profile.provider, who.to_lowercase());
            Some(Self::Named { identity, who })
        };
        let bound = bound.map(Self::Bound);
        bound.or_else(named).unwrap_or(Self::Unsaid)
    }

    /// Whether `profile` is for this account; `None` where it is for nobody yet.
    fn is_of(&self, profile: &Profile) -> Option<bool> {
        match self {
            Self::Bound(found) => profile.account().map(|bound| bound.same_account(found)),
            Self::Named { identity, .. } => {
                profile.identity.as_ref().map(|bound| bound == identity)
            }
            Self::Unsaid => None,
        }
    }

    /// As a person reads it.
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Bound(found) => describe_binding(found),
            Self::Named { who, .. } => who.clone(),
            Self::Unsaid => String::new(),
        }
    }

    /// Whether `profile` may keep the sign-in: the account is its own, or nobody's yet.
    ///
    /// # Errors
    ///
    /// It is another profile's account, or not the one that `profile` is for.
    pub fn may_be(&self, profile: &Profile, registry: &Registry) -> Result<(), Elsewhere> {
        let mut others = registry.profiles.iter().filter(|p| p.name != profile.name);
        let taken = others.find(|other| self.is_of(other) == Some(true));
        let is_another = self.is_of(profile) == Some(false);
        let refused = taken.map(|other| self.taken_by(&other.name));
        let refused = refused.or_else(|| is_another.then(|| self.not_of(profile)));
        refused.map_or(Ok(()), Err)
    }

    fn taken_by(&self, name: &str) -> Elsewhere {
        Elsewhere {
            why: format!("{} is already \"{name}\"", self.words()),
            fix: format!(
                "Two profiles on one account share one quota. Sign in as the other account, or remove \"{name}\" first."
            ),
        }
    }

    fn not_of(&self, profile: &Profile) -> Elsewhere {
        let (name, landed) = (&profile.name, self.words());
        let own = is_for(profile).unwrap_or_default();
        let hint = match self {
            Self::Bound(_) => {
                "One address can hold two accounts: pick the other organisation on the consent screen. "
            }
            Self::Named { .. } | Self::Unsaid => "",
        };
        Elsewhere {
            why: format!("\"{name}\" is for {own}, and that sign-in landed on {landed}"),
            fix: format!(
                "{hint}For {landed}, add a profile of its own: `cdeck account add <name>`."
            ),
        }
    }

    /// What is written of `profile` to make it this account's; `None` where it is already
    /// somebody's.
    #[must_use]
    pub fn binds(&self, profile: &Profile) -> Option<Value> {
        let is_free = self.is_of(profile).is_none();
        match self {
            Self::Bound(found) => {
                let account = json!({
                    "accountUuid": found.account_uuid,
                    "organizationUuid": found.organization_uuid,
                    "email": found.email,
                    "organization": found.organization,
                    "boundAt": Now::real().iso(),
                });
                is_free.then(|| json!({ "account": account }))
            }
            Self::Named { identity, .. } => is_free.then(|| json!({ "identity": identity })),
            Self::Unsaid => None,
        }
    }
}

/// The account that a profile is for, as a person reads it; `None` until it is first signed in.
#[must_use]
pub fn is_for(profile: &Profile) -> Option<String> {
    let named = || {
        let identity = profile.identity.as_deref()?;
        let who = identity.split_once(':').map_or(identity, |(_, who)| who);
        Some(who.to_owned())
    };
    profile.account().map(describe_binding).or_else(named)
}

/// A Claude account as a person reads it, by its id where it has no address.
#[must_use]
pub fn describe_binding(binding: &Binding) -> String {
    let label = account_label(Some(&Identity {
        email: binding.email.clone(),
        organization: binding.organization.clone(),
        ..Identity::default()
    }));
    label.unwrap_or_else(|| {
        let id: String = binding.account_uuid.chars().take(SHORT_ID).collect();
        format!("account {id}")
    })
}
