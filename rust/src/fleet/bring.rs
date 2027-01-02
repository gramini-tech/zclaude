//! What a machine that joins a fleet brings along. The same account may have another name there, and
//! one name may stand for two accounts.

use std::collections::BTreeMap;

use serde_json::Value;

use super::entries::{Entries, Entry, Key, Kind, Secret};
use crate::model::paths::MAX_NAME_LENGTH;

/// Kinds whose entries have the name of an account.
const OF_AN_ACCOUNT: [Kind; 4] = [Kind::Profile, Kind::Login, Kind::YearToken, Kind::ApiKey];
/// Kinds whose value is the name of an account.
const NAMES_AN_ACCOUNT: [Kind; 2] = [Kind::Active, Kind::Pin];

/// Kinds that are about the machines of one fleet, and stay with it.
const STAYS: [Kind; 9] = [
    Kind::Name,
    Kind::Member,
    Kind::Gone,
    Kind::Note,
    Kind::Files,
    Kind::Drive,
    Kind::Cloud,
    Kind::Recovery,
    Kind::Seal,
];

/// A machine's name as a part of an account's: "MacBook-Pro.local" becomes "macbook-pro".
#[must_use]
pub fn tag(label: &str) -> String {
    let lower = label.to_lowercase();
    let bare = lower.strip_suffix(".local").unwrap_or(&lower);
    let words = bare.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    if words.is_empty() {
        "here".to_owned()
    } else {
        words.join("-")
    }
}

/// The entry under the names that `called` gives the accounts.
fn renamed(key: &Key, entry: &Entry, called: &BTreeMap<String, String>) -> (Key, Entry) {
    let (mut key, mut entry) = (key.clone(), entry.clone());
    if OF_AN_ACCOUNT.contains(&key.kind)
        && let Some(name) = called.get(&key.name)
    {
        key.name.clone_from(name);
    }
    if NAMES_AN_ACCOUNT.contains(&key.kind)
        && let Some(name) = entry.read::<String>().and_then(|name| called.get(&name))
    {
        entry.value = Some(Secret(name.as_str().into()));
    }
    (key, entry)
}

impl Entries {
    /// What a machine that joins the fleet of `theirs` brings along of its own: all that is not
    /// about machines, and that nobody there ever wrote or deleted. An account that the fleet has
    /// goes by its name there; another one with a name that is taken gets this machine's behind it.
    #[must_use]
    pub fn brought_to(&self, theirs: &Self) -> Self {
        let called = self.called_there(theirs);
        let all = self.0.iter();
        let is_along = |key: &Key, entry: &Entry| {
            entry.value.is_some() && !STAYS.contains(&key.kind) && !theirs.0.contains_key(key)
        };
        let along = all.map(|(key, entry)| renamed(key, entry, &called));
        // Of two that become one it is the same which stays.
        Self(along.filter(|(key, entry)| is_along(key, entry)).collect())
    }

    /// The accounts of this that have another name in the fleet of `theirs`.
    fn called_there(&self, theirs: &Self) -> BTreeMap<String, String> {
        let (mine, there) = (self.accounts(), theirs.accounts());
        let mut called = BTreeMap::new();
        for (name, who) in &mine {
            let is_it = |is: &Option<String>| who.is_some() && is == who;
            let same = there.iter().filter(|(_, is)| is_it(is));
            let same: Vec<&String> = same.map(|(name, _)| name).collect();
            let is_taken = there.contains_key(name) && self.is_another(name, theirs);
            let to = match same.first() {
                _ if same.contains(&name) => None,
                Some(there) => Some((*there).clone()),
                None => is_taken.then(|| self.free_beside(name, theirs)),
            };
            called.extend(to.map(|to| (name.clone(), to)));
        }
        called
    }

    /// Whether `name` stands for one account here and for another in `theirs`. Where one of them
    /// has not signed in yet, it is the same.
    fn is_another(&self, name: &str, theirs: &Self) -> bool {
        let provider = |of: &Self| {
            let record: Option<Value> = of.get(&Kind::Profile.of(name));
            record.and_then(|record| record.get("provider").cloned())
        };
        let whose = (self.account(name), theirs.account(name));
        provider(self) != provider(theirs)
            || matches!(whose, (Some(mine), Some(theirs)) if mine != theirs)
    }

    /// `name` with this machine's name behind it, as nobody has it in either.
    fn free_beside(&self, name: &str, theirs: &Self) -> String {
        let label = self.members().into_iter().next();
        let tag = tag(&label.map(|(_, member)| member.label).unwrap_or_default());
        let base: String = format!("{name}-{tag}")
            .chars()
            .take(MAX_NAME_LENGTH - 4)
            .collect();
        let numbered = (2..).map(|n: u32| format!("{base}-{n}"));
        let is_free = |name: &String| {
            let key = Kind::Profile.of(name.as_str());
            !self.0.contains_key(&key) && !theirs.0.contains_key(&key)
        };
        let mut names = std::iter::once(base.clone()).chain(numbered);
        names.find(is_free).unwrap_or(base)
    }
}

#[cfg(test)]
#[path = "bring_tests.rs"]
mod tests;
