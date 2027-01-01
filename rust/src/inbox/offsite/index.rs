//! Which file in Firestore holds what of the chat.

mod changes;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::fleet::sealed::FULL;
use crate::inbox::chat::Chat;
use crate::inbox::room::Writer;
use crate::session::ids::PileId;
use crate::wire::made::Row;

/// Some lines of one book, in a file of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub machine: String,
    pub born: u64,
    pub from: u64,
    pub upto: u64,
    pub bytes: u64,
    /// How many of them were taken out when the file was made.
    pub out: u64,
}

impl Part {
    pub(super) fn writer(&self) -> Writer {
        Writer {
            machine: self.machine.clone(),
            born: self.born,
        }
    }

    /// The lines that are in `plain`, as another machine would send them.
    pub(super) fn rows(&self, plain: &[u8]) -> Vec<Row> {
        let lines = plain.split_inclusive(|byte| *byte == b'\n');
        let rows = (self.from..=self.upto).zip(lines).map(|(n, line)| Row {
            machine: self.machine.clone(),
            born: self.born,
            n,
            what: String::new(),
            value: line.trim_ascii_end().to_vec().into(),
        });
        rows.collect()
    }
}

/// What there is of one month, as it lies there.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Volume {
    pub month: String,
    /// By the file that they are in.
    parts: BTreeMap<String, Part>,
    /// The files that each picture is in, one behind the other.
    piles: BTreeMap<PileId, Vec<String>>,
    /// Where this is written.
    #[serde(skip)]
    pub file: Option<String>,
}

impl Volume {
    pub(super) fn is_empty(&self) -> bool {
        self.parts.is_empty() && self.piles.is_empty()
    }

    fn files(&self) -> impl Iterator<Item = &String> {
        self.parts.keys().chain(self.piles.values().flatten())
    }
}

/// Lines of a book that no file has: from one to another.
pub type Gap = (Writer, u64, u64);

/// All months.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Index {
    pub volumes: BTreeMap<String, Volume>,
    /// The months that are not written as they are here.
    pub changed: BTreeSet<String>,
    /// Files that no month names any more once it is written.
    pub out: Vec<String>,
    /// How many files were made since the months were written.
    pub made: usize,
}

impl Index {
    fn parts(&self) -> impl Iterator<Item = (&String, &Part)> {
        self.volumes.values().flat_map(|volume| &volume.parts)
    }

    /// All of them, those of a book one after the other.
    pub(super) fn in_order(&self) -> Vec<(String, Part)> {
        let mut parts: Vec<_> = self.parts().collect();
        parts.sort_by_key(|(_, part)| (&part.machine, part.born, part.from));
        let parts = parts.into_iter();
        parts
            .map(|(file, part)| (file.clone(), part.clone()))
            .collect()
    }

    /// Every file that is named here.
    pub(super) fn files(&self) -> BTreeSet<String> {
        let all = self.volumes.values().flat_map(Volume::files);
        all.cloned().collect()
    }

    /// What no file has of the books that are as long as `have` says.
    pub(super) fn gaps(&self, have: &BTreeMap<Writer, u64>) -> Vec<Gap> {
        let mut next: BTreeMap<Writer, u64> = BTreeMap::new();
        let mut gaps = Vec::new();
        for (_, part) in self.in_order() {
            let writer = part.writer();
            let has = have.get(&writer).copied().unwrap_or_default();
            let next = next.entry(writer.clone()).or_insert(1);
            gaps.push((writer, *next, has.min(part.from - 1)));
            *next = part.upto.max(*next - 1) + 1;
        }
        for (writer, has) in have {
            let from = next.get(writer).copied().unwrap_or(1);
            gaps.push((writer.clone(), from, *has));
        }
        gaps.retain(|(_, from, upto)| from <= upto);
        gaps
    }

    /// Small files become one with those that follow, so that a year of talk is no heap of them:
    /// where `part` begins with the ones before it that are not much longer than itself, and which
    /// files that makes needless.
    pub(super) fn joined(&self, part: &Part) -> (u64, Vec<String>) {
        let (mut from, mut bytes, mut files) = (part.from, part.bytes, Vec::new());
        let ours = self
            .parts()
            .filter(|(_, one)| (&one.machine, one.born) == (&part.machine, part.born));
        let by_end: BTreeMap<u64, _> = ours.map(|(file, one)| (one.upto, (file, one))).collect();
        while let Some((file, before)) = by_end.get(&(from - 1)) {
            if before.bytes > bytes * 2 || before.bytes + bytes > FULL {
                break;
            }
            from = before.from;
            bytes += before.bytes;
            files.push((*file).clone());
        }
        (from, files)
    }

    /// The pictures and files of `chat` that are not there.
    #[must_use]
    pub fn missing(&self, chat: &Chat) -> Vec<PileId> {
        let mut shown = chat.shown_files();
        shown.retain(|pile| self.pile(pile).is_none());
        shown.into_iter().collect()
    }

    /// The files that `pile` is in.
    #[must_use]
    pub fn pile(&self, pile: &PileId) -> Option<&Vec<String>> {
        let mut volumes = self.volumes.values();
        volumes.find_map(|volume| volume.piles.get(pile))
    }
}
