//! The machines of a fleet. Each was let in by one that was in already, which signed for it; so a
//! machine that was away can tell a member that it has never heard of from a stranger.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::age::Recipient;
use super::entries::{Entries, Kind};
use super::keys::{Keys, Public, id_of};

/// A machine as the others know it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub label: String,
    /// What the store is sealed to ([`Recipient`]).
    pub key: String,
    /// What it proves itself with on a line.
    pub line: Public,
    /// Where its daemon can be dialled; empty when it listens to itself alone.
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub port: u16,
    pub joined_ms: i64,
    /// Who let it in, and that machine's signature. `None`: it began the fleet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub let_in: Option<LetIn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetIn {
    pub by: String,
    pub signature: String,
}

fn said(fleet: &str, id: &str) -> Vec<u8> {
    format!("cdeck: {id} is a machine of the fleet {fleet}").into_bytes()
}

impl Member {
    /// This machine, before anybody else is there.
    #[must_use]
    pub fn first(keys: &Keys, label: String, now: i64) -> Self {
        Self {
            label,
            key: keys.public.to_string(),
            line: keys.line.clone(),
            addresses: Vec::new(),
            port: 0,
            joined_ms: now,
            let_in: None,
        }
    }

    /// The same, let into `fleet` by the machine of `keys`.
    #[must_use]
    pub fn let_in_by(mut self, keys: &Keys, fleet: &str) -> Option<Self> {
        let signature = keys.sign(&said(fleet, &self.id()?));
        self.let_in = Some(LetIn {
            by: keys.id.clone(),
            signature: STANDARD.encode(signature),
        });
        Some(self)
    }

    #[must_use]
    pub fn recipient(&self) -> Option<Recipient> {
        Recipient::from_text(&self.key)
    }

    /// Its id, which its keys give it.
    #[must_use]
    pub fn id(&self) -> Option<String> {
        Some(id_of(&self.recipient()?, &self.line))
    }
}

impl Entries {
    /// Whether the machine was taken out.
    #[must_use]
    pub fn is_gone(&self, id: &str) -> bool {
        self.get::<serde_json::Value>(&Kind::Gone.of(id)).is_some()
    }

    /// The machines of the fleet, by id.
    #[must_use]
    pub fn members(&self) -> Vec<(String, Member)> {
        let all = self.all::<Member>(Kind::Member);
        let are_in = all.filter(|(id, _)| !self.is_gone(id));
        are_in.map(|(id, member)| (id.to_owned(), member)).collect()
    }

    /// The machine `id`, if it is in.
    #[must_use]
    pub fn member(&self, id: &str) -> Option<Member> {
        let member: Member = self.get(&Kind::Member.of(id))?;
        let is_itself = member.id().as_deref() == Some(id);
        (is_itself && !self.is_gone(id)).then_some(member)
    }

    /// What a machine that joins the fleet of `theirs` brings along of its own: all that is not about
    /// machines, and that nobody there ever wrote or deleted.
    #[must_use]
    pub fn brought_to(&self, theirs: &Self) -> Self {
        let is_its_own = |kind| {
            use Kind::{Files, Gone, Google, Member, Name, Note, Recovery, Seal};
            [Name, Member, Gone, Note, Files, Google, Recovery, Seal].contains(&kind)
        };
        let along = self.0.iter().filter(|(key, entry)| {
            !is_its_own(key.kind) && entry.value.is_some() && !theirs.0.contains_key(key)
        });
        Self(along.map(|(k, e)| (k.clone(), e.clone())).collect())
    }

    /// What the signature of the machine `id` is checked with, or of the key behind the passphrase.
    fn signer(&self, id: &str) -> Option<Public> {
        let recovery = self.recovery().filter(|recovery| recovery.id == id);
        let member = || self.member(id).map(|member| member.line);
        recovery.map(|recovery| recovery.line).or_else(member)
    }

    /// The same for one that may have been taken out since: those that it let in are still in.
    fn once(&self, id: &str) -> Option<Public> {
        let member: Option<Member> = self.get(&Kind::Member.of(id));
        member.map(|member| member.line)
    }

    /// The key of the machine `id` on a line, where this copy knows it, or `theirs` shows who let
    /// it in, and who let in that one, up to a machine that this copy knows.
    #[must_use]
    pub fn line_of(&self, id: &str, theirs: &Self, fleet: &str) -> Option<Public> {
        let mut at = id.to_owned();
        let mut line = None;
        // A chain that is longer than there are machines goes round in a circle.
        for _ in 0..=theirs.0.len() {
            if self.is_gone(&at) {
                return None;
            }
            if let Some(known) = self.signer(&at) {
                return Some(line.unwrap_or(known));
            }
            let (its_line, by) = self.let_in(&at, theirs, fleet)?;
            line.get_or_insert(its_line);
            at = by;
        }
        None
    }

    /// The key of `id` and who let it in, by the signature that `theirs` has of that one.
    fn let_in(&self, id: &str, theirs: &Self, fleet: &str) -> Option<(Public, String)> {
        let member = theirs.member(id)?;
        let by = member.let_in?;
        let signature = STANDARD.decode(&by.signature).ok()?;
        let signer = self.signer(&by.by).or_else(|| theirs.once(&by.by))?;
        let is_so = signer.signed(&said(fleet, id), &signature);
        is_so.then_some((member.line, by.by))
    }
}
