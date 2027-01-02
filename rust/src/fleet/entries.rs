//! What the machines of a fleet have in common: who they are, accounts, logins, keys, settings.
//! Each entry says when it was written and by whom, so two copies put together give the same
//! whichever way round, and nothing that was deleted comes back.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What an entry is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// What the fleet is called.
    Name,
    /// A machine of the fleet.
    Member,
    /// One that was taken out: its key is never taken again.
    Gone,
    /// An account, as the registry has it.
    Profile,
    /// The login of an account that signs in.
    Login,
    /// A token that stands in for a login while there is none.
    YearToken,
    /// The key of an account that pays by the token, or by a plan with keys.
    ApiKey,
    McpServer,
    McpLogin,
    /// A key that commands get as a variable.
    Var,
    /// The owner's rule for a machine.
    Note,
    /// The account of a folder.
    Pin,
    Router,
    Active,
    /// The list of the shared files.
    Files,
    /// The sign-in to the owner's Google Drive.
    Drive,
    /// The sign-in to their browser deck: to its Firestore and to its relay.
    Cloud,
    /// How the store is opened when no machine is left.
    Recovery,
    /// What opens the files and the chat at Google: a new one from each removal of a machine on.
    Seal,
    /// What makes the six digits that let a browser in.
    Code,
    /// A browser that was let in, by its public key.
    Browser,
    /// What signs the notices of the fleet, and under a browser's key where and when it is told them.
    Push,
    /// Of a later version than this one: kept and passed on.
    Unknown,
}

const NAMED: [(Kind, &str); 22] = [
    (Kind::Name, "name"),
    (Kind::Member, "member"),
    (Kind::Gone, "gone"),
    (Kind::Profile, "profile"),
    (Kind::Login, "login"),
    (Kind::YearToken, "year-token"),
    (Kind::ApiKey, "api-key"),
    (Kind::McpServer, "mcp-server"),
    (Kind::McpLogin, "mcp-login"),
    (Kind::Var, "var"),
    (Kind::Note, "note"),
    (Kind::Pin, "pin"),
    (Kind::Router, "router"),
    (Kind::Active, "active"),
    (Kind::Files, "files"),
    (Kind::Drive, "google"),
    (Kind::Cloud, "cloud"),
    (Kind::Recovery, "recovery"),
    (Kind::Seal, "seal"),
    (Kind::Code, "code"),
    (Kind::Browser, "browser"),
    (Kind::Push, "push"),
];

/// `login/work`, or `router` of which there is one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(from = "String")]
pub struct Key {
    pub kind: Kind,
    pub name: String,
}

impl Kind {
    /// Whether what stands there is a [`Login`].
    #[must_use]
    pub const fn is_a_login(self) -> bool {
        matches!(self, Self::Login | Self::McpLogin)
    }

    #[must_use]
    pub fn of(self, name: impl Into<String>) -> Key {
        let name = name.into();
        Key { kind: self, name }
    }

    #[must_use]
    pub const fn alone(self) -> Key {
        let name = String::new();
        Key { kind: self, name }
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let named = NAMED.iter().find(|(kind, _)| *kind == self.kind);
        let kind = named.map_or("", |(_, text)| text);
        let both = !kind.is_empty() && !self.name.is_empty();
        write!(f, "{kind}{}{}", if both { "/" } else { "" }, self.name)
    }
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl From<String> for Key {
    fn from(text: String) -> Self {
        let (kind, name) = text.split_once('/').unwrap_or((&text, ""));
        match NAMED.iter().find(|(_, named)| *named == kind) {
            Some((kind, _)) => kind.of(name),
            None => Kind::Unknown.of(text),
        }
    }
}

/// A value that may hold a token or a key. It never prints.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub Value);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When it was written, in milliseconds since 1970.
    pub at: i64,
    /// The machine that wrote it.
    pub by: String,
    /// `None`: deleted. That is never forgotten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Secret>,
}

/// The end of a token that has none.
pub const NEVER: i64 = i64::MAX;

/// The login of an account. What is newer goes by `sign_in` and `renewed`, whatever the clocks say.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// The provider's answer, as the account's own code keeps it.
    pub grant: Value,
    /// When the token that is used ends; [`NEVER`] where it does not.
    pub until_ms: i64,
    /// When it was given.
    pub from_ms: i64,
    /// Which sign-in it comes from: its time, and later than any before it.
    pub sign_in: i64,
    /// How often it was renewed since.
    pub renewed: u64,
    /// The file that the next renewal has to be the first to make ([`super::claim`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    /// The file that this one came by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub came_by: Option<String>,
    /// The company let nobody in with it any more, in these words: it needs a new sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
}

impl Login {
    /// Whether this one comes after `other`: from a later sign-in, or renewed more often since.
    #[must_use]
    pub fn is_after(&self, other: &Self) -> bool {
        (self.sign_in, self.renewed) > (other.sign_in, other.renewed)
    }
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            sign_in, renewed, ..
        } = self;
        write!(f, "Login({sign_in}, {renewed})")
    }
}

/// What decides between two entries: the first of these that differs, the higher wins.
type Rank = (i64, u64, i64, String, String);

impl Entry {
    /// The value as a `T`; `None` too where it is of another shape.
    #[must_use]
    pub fn read<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_value(self.value.as_ref()?.0.clone()).ok()
    }

    /// A deletion counts from its time, and as the last of what a sign-in before it became.
    fn rank(&self, kind: Kind) -> Rank {
        let login = kind.is_a_login().then(|| self.read::<Login>());
        let (first, second) = match login {
            None => (self.at, 0),
            Some(None) => (self.at, u64::MAX),
            Some(Some(login)) => (login.sign_in, login.renewed),
        };
        let text = self.value.as_ref().map(|value| value.0.to_string());
        let text = text.unwrap_or_default();
        (first, second, self.at, self.by.clone(), text)
    }

    /// The earliest time at which another entry comes after this one.
    fn after(&self) -> i64 {
        let signed_in = self.read::<Login>().map_or(0, |login| login.sign_in);
        self.at.max(signed_in) + 1
    }
}

/// A stamp may be ahead of the leader's clock by this much; one further off is a wrong clock.
const AHEAD_MS: i64 = 5 * 60_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Entries(pub BTreeMap<Key, Entry>);

impl Entries {
    /// The value of `key`, unless it was deleted.
    #[must_use]
    pub fn get<T: DeserializeOwned>(&self, key: &Key) -> Option<T> {
        self.0.get(key)?.read()
    }

    /// What there is of one kind, by name.
    pub fn all<T: DeserializeOwned>(&self, kind: Kind) -> impl Iterator<Item = (&str, T)> {
        let from = self.0.range(kind.alone()..);
        let of = from.take_while(move |(key, _)| key.kind == kind);
        of.filter_map(|(key, entry)| Some((key.name.as_str(), entry.read()?)))
    }

    /// Write `value` at `key` now, or delete it.
    pub fn put(&mut self, key: Key, value: Option<Value>, by: &str, now: i64) {
        let entry = Entry {
            at: self.time_at(&key, now),
            by: by.to_owned(),
            value: value.map(Secret),
        };
        self.0.insert(key, entry);
    }

    /// The time of what is written at `key` now. It is later than what is there, also where that
    /// one's writer had a clock that runs ahead.
    #[must_use]
    pub fn time_at(&self, key: &Key, now: i64) -> i64 {
        let least = self.0.get(key).map_or(i64::MIN, Entry::after);
        now.max(least)
    }

    /// Whether `login` comes after what is at `key`, or is the same one with more known of it.
    #[must_use]
    pub fn takes(&self, key: &Key, login: &Login) -> bool {
        self.0
            .get(key)
            .is_none_or(|entry| match entry.read::<Login>() {
                Some(held) => !held.is_after(login),
                None => entry.at < login.sign_in,
            })
    }

    /// What makes the value of `from` that of `to`; nothing where there is none.
    #[must_use]
    pub fn moved(&self, from: &Key, to: &Key) -> Vec<(Key, Option<Value>)> {
        let Some(mut value) = self.get::<Value>(from) else {
            return Vec::new();
        };
        // It comes after what was at `to` once, also where that was a later sign-in.
        if let Some(login) = self.get::<Login>(from).filter(|_| from.kind.is_a_login())
            && let Some(sign_in) = value.get_mut("sign_in")
        {
            *sign_in = self.time_at(to, login.sign_in).into();
        }
        vec![(to.clone(), Some(value)), (from.clone(), None)]
    }

    /// Both together: of two entries the later one. Whether anything of `theirs` was taken.
    pub fn merge(&mut self, theirs: Self) -> bool {
        let mut is_other = false;
        for (key, entry) in theirs.0 {
            let is_later = |held: &Entry| entry.rank(key.kind) > held.rank(key.kind);
            if self.0.get(&key).is_none_or(is_later) {
                is_other = true;
                self.0.insert(key, entry);
            }
        }
        is_other
    }

    /// What of this `theirs` lacks, or has in an earlier form.
    #[must_use]
    pub fn beyond(&self, theirs: &Self) -> Self {
        let is_beyond = |(key, entry): &(&Key, &Entry)| {
            let held = theirs.0.get(key);
            held.is_none_or(|held| entry.rank(key.kind) > held.rank(key.kind))
        };
        let beyond = self.0.iter().filter(is_beyond);
        Self(beyond.map(|(k, e)| (k.clone(), e.clone())).collect())
    }

    /// Bring stamps from a clock that is far ahead back to `now`, but after what they replace in
    /// `held`: one wrong clock would else win against every change of the others.
    pub fn tame(&mut self, held: &Self, now: i64) {
        for (key, entry) in &mut self.0 {
            if entry.at > now + AHEAD_MS {
                let least = held.0.get(key).map_or(i64::MIN, Entry::after);
                entry.at = now.max(least);
            }
        }
    }
}

#[cfg(test)]
#[path = "entries_tests.rs"]
mod tests;
