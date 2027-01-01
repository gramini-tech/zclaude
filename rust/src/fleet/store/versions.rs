//! The versions of the store, between the leader and the others.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use prost::Message as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::{Done, STORE, Sealed, Store, Trouble, WAITING, is_signed, seal, version};
use crate::fleet::age;
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::keys::Public;
use crate::fleet::members::Member;
use crate::wire::made::Head;

impl Sealed {
    /// As it goes through a pipe, or lies in Firestore, with the fields of `beside`.
    #[must_use]
    pub fn to_text(&self, mut beside: Value) -> Value {
        if let Some(fields) = beside.as_object_mut() {
            let head = STANDARD.encode(self.head.encode_to_vec());
            fields.insert("head".to_owned(), json!(head));
            fields.insert("file".to_owned(), json!(STANDARD.encode(&self.file)));
        }
        beside
    }

    #[must_use]
    pub fn from_text(text: &Value) -> Option<Self> {
        let part = |of| STANDARD.decode(text.get(of)?.as_str()?).ok();
        Some(Self {
            head: Head::decode(&*part("head")?).ok()?,
            file: part("file")?,
        })
    }
}

/// What was brought to the leader, and the version that it made of it.
pub struct Sent {
    pub entries: Entries,
    pub made: Head,
}

impl Sent {
    fn is_in(&self, head: &Head) -> bool {
        head.signer == self.made.signer && version(head) >= version(&self.made)
    }
}

impl Store {
    /// What is in `theirs`, which one of the fleet has to have signed.
    pub fn look_into(&self, theirs: &Sealed) -> Done<Entries> {
        let mine = self.sealed()?;
        let known = self.open(STORE, &mine.file)?;
        self.checked(theirs, &mine.head.fleet, &known)
    }

    /// Entries that another machine changed, sealed to this one as they travel.
    pub fn received(&self, sealed: &[u8]) -> Done<Entries> {
        self.open(WAITING, sealed)
    }

    /// As the leader: what `changed` elsewhere and what waits here become the next version, if
    /// there is any of it, or if this machine did not lead before.
    pub fn lead(&self, term: u64, mut changed: Entries) -> Done<Head> {
        let _held = self.lock()?;
        let held = self.held()?;
        let mut entries = self.open(STORE, &self.sealed()?.file)?;
        changed.merge(held.waiting.clone());
        changed.tame(&entries, crate::model::time::now_ms());
        let is_news = entries.merge(changed);
        let is_other = held.head.signer != self.keys.id || held.head.term != term;
        if !is_news && !is_other {
            return Ok(held.head);
        }
        let name = entries.get(&Kind::Name.alone());
        let next = Head {
            term,
            version: held.head.version + 1,
            name: name.unwrap_or_else(|| held.head.name.clone()),
            ..held.head
        };
        self.next(next, &entries, &held.waiting)
    }

    /// Write the version `head` of the store, in which is what waited here.
    fn next(&self, head: Head, entries: &Entries, waited: &Entries) -> Done<Head> {
        let sealed = seal(&self.keys, head, entries)?;
        self.write(&sealed)?;
        self.arrived(waited)?;
        Ok(sealed.head)
    }

    /// What was `sent` is with the leader and waits no more, unless it changed again meanwhile.
    fn arrived(&self, sent: &Entries) -> Done<()> {
        let mut waiting = self.waiting()?;
        let before = waiting.0.len();
        waiting
            .0
            .retain(|key, entry| sent.0.get(key) != Some(entry));
        if waiting.0.len() == before {
            return Ok(());
        }
        self.wait(&waiting)
    }

    /// Take `theirs` like any other, on a machine that is not the leader. Once a version is here in
    /// which the leader put what was `sent`, that waits no more. Until then it does, or this machine
    /// would go back to what was before.
    pub fn take_after(&self, theirs: &Sealed, sent: &Sent) -> Done<bool> {
        let taken = self.take(theirs)?;
        if sent.is_in(&theirs.head) {
            let _held = self.lock()?;
            self.arrived(&sent.entries)?;
        }
        Ok(taken)
    }

    /// The same, where the version that is here has it already.
    pub fn has_after_all(&self, sent: &Sent) -> Done<()> {
        let _held = self.lock()?;
        if sent.is_in(&self.sealed()?.head) {
            self.arrived(&sent.entries)?;
        }
        Ok(())
    }

    /// Take a newer version from another machine, if one that belongs to the fleet signed it. What
    /// only this copy had, from a leader that was cut off, waits for the new one. `false`: it is
    /// no newer.
    pub fn take(&self, theirs: &Sealed) -> Done<bool> {
        let _held = self.lock()?;
        let mine = self.sealed()?;
        if version(&theirs.head) <= version(&mine.head) && theirs.head.signer == mine.head.signer {
            return Ok(false);
        }
        self.wait_too(self.alone(&mine, theirs)?)?;
        self.write(theirs).map(|()| true)
    }

    /// What `mine` has and `theirs`, which one of the fleet has to have signed, has not.
    fn alone(&self, mine: &Sealed, theirs: &Sealed) -> Done<Entries> {
        let entries = self.open(STORE, &mine.file)?;
        let new = self.checked(theirs, &mine.head.fleet, &entries)?;
        Ok(entries.beyond(&new))
    }

    /// What this copy had `alone` waits for the leader, with what waits already.
    fn wait_too(&self, mut alone: Entries) -> Done<()> {
        alone.0.extend(self.waiting()?.0);
        if alone.0.is_empty() {
            return Ok(());
        }
        self.wait(&alone)
    }

    fn checked(&self, theirs: &Sealed, fleet: &str, known: &Entries) -> Done<Entries> {
        let new = self.opened(theirs)?;
        let line = known.line_of(&theirs.head.signer, &new, fleet);
        let is_ours = theirs.head.fleet == fleet && is_signed(&theirs.head, line);
        is_ours.then_some(new).ok_or(Trouble::Stranger)
    }

    fn opened(&self, theirs: &Sealed) -> Done<Entries> {
        let is_whole = theirs.head.sha256 == Sha256::digest(&theirs.file).as_slice();
        let file = is_whole.then_some(&theirs.file);
        self.open(STORE, file.ok_or(Trouble::Damaged(STORE))?)
    }

    /// Become a machine of the fleet of `theirs`, as the machine `by` gave it on a line of its own
    /// key. What this machine has alone, and `bring` makes of it, comes along.
    pub fn join(
        &self,
        theirs: &Sealed,
        by: &Public,
        bring: impl FnOnce(&Entries, &Entries) -> Entries,
    ) -> Done<()> {
        let _held = self.lock()?;
        let new = self.opened(theirs)?;
        let members = new.members();
        let is_in = members.iter().any(|(_, member)| member.line == *by);
        let signer = members
            .into_iter()
            .find(|(id, _)| *id == theirs.head.signer);
        if !is_in || !is_signed(&theirs.head, signer.map(|(_, member)| member.line)) {
            return Err(Trouble::Stranger);
        }
        self.wait(&bring(&self.held()?.entries, &new))?;
        self.write(theirs)
    }

    /// Changes, sealed to the machine that leads.
    #[must_use]
    pub fn sealed_for(changes: &Entries, leader: &Member) -> Option<Vec<u8>> {
        age::seal(&serde_json::to_vec(changes).ok()?, &[leader.recipient()?])
    }
}
