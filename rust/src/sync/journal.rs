//! The sync journal (src/sync/journal.js): each machine writes only its own file,
//! a hybrid logical clock stamps every write, and every machine keeps, per key,
//! the write with the largest stamp. A deletion is a write of null (a tombstone),
//! forgotten after 90 days.

use std::cmp::Ordering;

use serde_json::{Map, Value, json};

use crate::model::time::iso;
use crate::sync::crypto::{CryptoError, Key, Sealed, open, seal};

/// How long a deletion is kept.
pub const TOMBSTONE_DAYS: i64 = 90;
const DAY_MS: i64 = 86_400_000;

/// Wall milliseconds, a counter, and the machine that issued it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub wall: i64,
    pub counter: i64,
    pub machine: String,
}

impl Stamp {
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!([self.wall, self.counter, self.machine])
    }

    /// A stamp from `[wall, counter, machine]`; anything else is not one.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let [wall, counter, machine] = value.as_array()?.as_slice() else {
            return None;
        };
        Some(Self {
            wall: wall.as_i64()?,
            counter: counter.as_i64()?,
            machine: machine.as_str()?.to_owned(),
        })
    }
}

impl Ord for Stamp {
    /// Wall, then counter, then the machine id as a plain string.
    fn cmp(&self, other: &Self) -> Ordering {
        self.wall
            .cmp(&other.wall)
            .then(self.counter.cmp(&other.counter))
            .then_with(|| {
                self.machine
                    .encode_utf16()
                    .cmp(other.machine.encode_utf16())
            })
    }
}

impl PartialOrd for Stamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A machine's clock: the next stamp is never older than the last one it issued
/// or the newest it has seen from anywhere.
#[derive(Debug, Clone)]
pub struct Clock {
    machine: String,
    latest: Stamp,
}

impl Clock {
    #[must_use]
    pub fn new(machine: &str, last: Option<Stamp>) -> Self {
        Self {
            machine: machine.to_owned(),
            latest: last.unwrap_or(Stamp {
                wall: 0,
                counter: 0,
                machine: machine.to_owned(),
            }),
        }
    }

    pub fn tick(&mut self, now: i64) -> Stamp {
        let wall = now.max(self.latest.wall);
        let counter = if wall == self.latest.wall {
            self.latest.counter + 1
        } else {
            0
        };
        self.latest = Stamp {
            wall,
            counter,
            machine: self.machine.clone(),
        };
        self.latest.clone()
    }

    /// Note a stamp read from another machine, so the next write outranks it.
    pub fn observe(&mut self, stamp: &Stamp) {
        if *stamp > self.latest {
            self.latest = Stamp {
                wall: stamp.wall,
                counter: stamp.counter,
                machine: self.machine.clone(),
            };
        }
    }

    #[must_use]
    pub fn last(&self) -> &Stamp {
        &self.latest
    }
}

/// One key's latest write on one machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub h: Stamp,
    /// `Null` is a deletion.
    pub value: Value,
}

/// A machine's journal.
#[derive(Debug, Clone, PartialEq)]
pub struct Journal {
    pub machine: String,
    pub label: String,
    pub updated_at: String,
    /// In the order the keys were first written, as Node's object keeps them.
    pub entries: Vec<(String, Entry)>,
}

impl Journal {
    #[must_use]
    pub fn empty(machine: &str, label: &str) -> Self {
        Self {
            machine: machine.to_owned(),
            label: label.to_owned(),
            updated_at: iso(0),
            entries: Vec::new(),
        }
    }

    /// This journal with one more write (`null` deletes).
    pub fn record(&mut self, key: &str, value: &Value, stamp: &Stamp) {
        self.updated_at = iso(stamp.wall);
        let entry = Entry {
            h: stamp.clone(),
            value: value.clone(),
        };
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, held)) => *held = entry,
            None => self.entries.push((key.to_owned(), entry)),
        }
    }

    /// Without deletions older than [`TOMBSTONE_DAYS`].
    pub fn compact(&mut self, now: i64) {
        let cutoff = now - TOMBSTONE_DAYS * DAY_MS;
        self.entries
            .retain(|(_, e)| !e.value.is_null() || e.h.wall >= cutoff);
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut entries = Map::new();
        for (key, entry) in &self.entries {
            entries.insert(
                key.clone(),
                json!({ "h": entry.h.to_value(), "value": entry.value }),
            );
        }
        json!({
            "v": 1,
            "machine": self.machine,
            "label": self.label,
            "updatedAt": self.updated_at,
            "entries": entries,
        })
    }

    /// A journal from its plaintext; `None` when it is not one (an entry without a stamp is skipped, as Node's merge does).
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        if value.get("v").and_then(Value::as_i64) != Some(1) {
            return None;
        }
        let entries = value
            .get("entries")?
            .as_object()?
            .iter()
            .filter_map(|(key, entry)| {
                let h = Stamp::from_value(entry.get("h")?)?;
                let value = entry.get("value").cloned().unwrap_or(Value::Null);
                Some((key.clone(), Entry { h, value }))
            })
            .collect();
        let text = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Some(Self {
            machine: value.get("machine")?.as_str()?.to_owned(),
            label: text("label"),
            updated_at: text("updatedAt"),
            entries,
        })
    }
}

/// The Drive file name of a machine's journal.
#[must_use]
pub fn journal_name(machine: &str) -> String {
    format!("journal-{machine}.json")
}

/// A key's winning write across journals, and the machine it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Winner {
    pub h: Stamp,
    pub value: Value,
    pub machine: String,
}

/// Per key, the largest-stamped write across every journal, in first-seen order.
#[must_use]
pub fn merge<'a>(journals: impl IntoIterator<Item = &'a Journal>) -> Vec<(String, Winner)> {
    let mut winners: Vec<(String, Winner)> = Vec::new();
    for journal in journals {
        for (key, entry) in &journal.entries {
            let offer = Winner {
                h: entry.h.clone(),
                value: entry.value.clone(),
                machine: journal.machine.clone(),
            };
            match winners.iter_mut().find(|(k, _)| k == key) {
                Some((_, held)) if offer.h > held.h => *held = offer,
                Some(_) => {}
                None => winners.push((key.clone(), offer)),
            }
        }
    }
    winners
}

/// A journal as the bytes stored in Drive: the machine id in the clear, the rest
/// sealed under the vault key with the file's name as additional data.
pub fn seal_journal(journal: &Journal, vault_key: &Key) -> Result<String, CryptoError> {
    let plaintext = serde_json::to_string(&journal.to_value()).unwrap_or_default();
    let sealed = seal(
        vault_key,
        plaintext.as_bytes(),
        &journal_name(&journal.machine),
    )?;
    Ok(json!({ "v": 1, "machine": journal.machine, "sealed": sealed.to_value() }).to_string())
}

/// A journal from its stored bytes; refuses one whose sealed machine id differs from its file's.
pub fn open_journal(text: &str, vault_key: &Key) -> Result<Journal, CryptoError> {
    let outer: Value = serde_json::from_str(text)
        .map_err(|_| CryptoError::BadCiphertext("a journal".to_owned()))?;
    let machine = outer
        .get("machine")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let plain = open(
        vault_key,
        &Sealed::from_value(outer.get("sealed")),
        &journal_name(machine),
    )?;
    let inner: Value = serde_json::from_slice(&plain)
        .map_err(|_| CryptoError::BadCiphertext(journal_name(machine)))?;
    Journal::from_value(&inner)
        .filter(|j| j.machine == machine)
        .ok_or_else(|| {
            CryptoError::Format(format!(
                "The journal of {machine} is not in the format this zclaude reads. Run `zclaude sync off --erase`, then `zclaude sync on`."
            ))
        })
}

#[cfg(test)]
mod journal_tests;
