//! The key of what the fleet has in Firestore beside its store. It stands in the store, so a machine
//! that comes later opens what was put there before; and once a machine was taken out, all that is
//! new is sealed to another one.

use serde::{Deserialize, Serialize};

use super::age::{self, Identity, Recipient, Shut};
use super::entries::{Entries, Key, Kind};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seal {
    /// The one in use, then those before it.
    keys: Vec<String>,
}

impl Seal {
    fn after(before: Option<Self>) -> Option<Self> {
        let mut keys = vec![Identity::create().ok()?.to_text()];
        keys.extend(before.into_iter().flat_map(|before| before.keys));
        Some(Self { keys })
    }

    fn recipient(&self) -> Option<Recipient> {
        Identity::from_text(self.keys.first()?)?.recipient()
    }

    #[must_use]
    pub fn close(&self, plain: &[u8]) -> Option<Vec<u8>> {
        age::seal(plain, &[self.recipient()?])
    }

    /// # Errors
    ///
    /// It is sealed to none of the keys, or damaged.
    pub fn open(&self, file: &[u8]) -> Result<Vec<u8>, Shut> {
        let mut opened = Err(Shut::Foreign);
        for key in self.keys.iter().filter_map(|key| Identity::from_text(key)) {
            opened = age::open(file, &key);
            if !matches!(opened, Err(Shut::Foreign)) {
                break;
            }
        }
        opened
    }
}

impl Entries {
    #[must_use]
    pub fn seal(&self) -> Option<Seal> {
        self.get(&Kind::Seal.alone())
    }

    /// The seal that has to take the place of the one that is there, if there is none yet, or a
    /// machine that was taken out knows it.
    #[must_use]
    pub fn next_seal(&self) -> Option<Seal> {
        let made = self.0.get(&Kind::Seal.alone()).map(|entry| entry.at);
        let is_out = |key: &Key, at: i64| key.kind == Kind::Gone && made.is_some_and(|m| m < at);
        let is_known = self.0.iter().any(|(key, entry)| is_out(key, entry.at));
        (made.is_none() || is_known).then(|| Seal::after(self.seal()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_that_is_out_opens_nothing_new_and_the_others_open_all() {
        let mut all = Entries::default();
        let first = all.next_seal().unwrap();
        all.put(
            Kind::Seal.alone(),
            serde_json::to_value(&first).ok(),
            "me",
            10,
        );
        assert_eq!(all.next_seal(), None);
        all.put(
            Kind::Gone.of("1"),
            Some(serde_json::json!({ "label": "x" })),
            "me",
            20,
        );
        let second = all.next_seal().unwrap();
        let (old, new) = (first.close(b"old").unwrap(), second.close(b"new").unwrap());
        assert_eq!(second.open(&old).unwrap(), b"old");
        assert_eq!(second.open(&new).unwrap(), b"new");
        assert_eq!(first.open(&new), Err(Shut::Foreign));
    }
}
