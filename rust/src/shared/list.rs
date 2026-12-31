//! The list of the shared files: of each the hash of what is in it, or that it was deleted, and when.
//! Two lists put together give the same whichever way round.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::model::paths::hex;

/// When a file was written into the list: later than all that the machine `by` knew of then.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct At {
    pub ms: i64,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub at: At,
    /// What is in it, as every machine reads it; `None`: it was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// What was in it before: when it was deleted, and for a file that is put together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mode: u32,
    /// A link: in it is where it leads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_link: bool,
    /// When a person or a program wrote the file.
    #[serde(default)]
    pub edited_ms: i64,
    /// The version that lost against this one. A machine that has it lays it beside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<At>,
    /// The newest version of each other machine that is in this one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub knows: BTreeMap<String, i64>,
}

impl Written {
    /// Whether whoever wrote this knew of the version `at`.
    #[must_use]
    pub fn knows(&self, at: &At) -> bool {
        let of_theirs = self.knows.get(&at.by).copied();
        let newest = of_theirs.max((self.at.by == at.by).then_some(self.at.ms));
        newest.is_some_and(|ms| ms >= at.ms)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct List(pub BTreeMap<String, Written>);

#[must_use]
pub fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

impl List {
    pub fn merge(&mut self, theirs: Self) {
        for (name, written) in theirs.0 {
            let mine = self.0.get(&name);
            if mine.is_none_or(|mine| mine.at < written.at) {
                self.0.insert(name, written);
            }
        }
    }

    /// The time of the next change by the machine `by`.
    #[must_use]
    pub fn next(&self, by: &str, now_ms: i64) -> At {
        let last = self.0.values().map(|written| written.at.ms).max();
        At {
            ms: last.map_or(now_ms, |last| now_ms.max(last + 1)),
            by: by.to_owned(),
        }
    }

    /// As it travels, and what it is known by.
    #[must_use]
    pub fn sealed(&self) -> (String, Vec<u8>) {
        let text = serde_json::to_vec(self).unwrap_or_default();
        (hash(&text), text)
    }
}
