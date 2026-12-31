//! One round over all shared files.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use super::decide::{Step, step};
use super::known::Known;
use super::list::Written;
use super::scan::{Here, Local};
use super::stock::Stock;
use super::which::{is_put_together, is_shared};
use super::{Settled, Want};
use crate::fleet::store::Held;
use crate::model::time::now_ms;

/// Why something is not done yet.
pub(super) enum Later {
    Wants(Want),
    Hindered(io::Error),
}

impl From<io::Error> for Later {
    fn from(why: io::Error) -> Self {
        Self::Hindered(why)
    }
}

pub(super) type Done<T> = Result<T, Later>;

pub(super) struct Round<'a> {
    pub(super) held: &'a Held,
    pub(super) me: String,
    pub(super) known: Known,
    pub(super) stock: Stock,
    here: Here,
    pub(super) now_ms: i64,
    pub(super) settled: Settled,
}

impl<'a> Round<'a> {
    pub(super) fn new(held: &'a Held, me: &str, known: Known, stock: Stock, here: Here) -> Self {
        Self {
            held,
            me: me.to_owned(),
            known,
            stock,
            here,
            now_ms: now_ms(),
            settled: Settled::default(),
        }
    }

    pub(super) fn run(mut self) -> (Known, Settled) {
        let names: BTreeSet<&String> = self
            .known
            .list
            .0
            .keys()
            .chain(self.here.files.keys())
            .collect();
        let names = names.into_iter().filter(|name| self.is_told(name));
        for name in names.cloned().collect::<Vec<_>>() {
            match self.one(&name) {
                Ok(()) => {}
                Err(Later::Wants(want)) => self.settled.wants.push(want),
                Err(Later::Hindered(why)) => self.settled.hindered.push(format!("{name}: {why}")),
            }
        }
        self.end()
    }

    /// Whether this version knows the file, and what this machine has of it.
    fn is_told(&self, name: &str) -> bool {
        let is_here = is_shared(name) && self.stock.place.file(name).is_some();
        is_here && self.here.knows(name)
    }

    fn one(&mut self, name: &str) -> Done<()> {
        let here = self.here.files.get(name).cloned();
        let there = self.known.list.0.get(name).cloned();
        let sha = here.as_ref().map(|local| &*local.sha);
        let agreed = self.known.agreed.get(name);
        let next = step(&self.me, sha, there.as_ref(), agreed);
        match (next, here, there) {
            (Step::Agree, _, Some(there)) => self.agree(name, &there),
            (Step::Take { lost }, here, Some(there)) => {
                self.take(name, here.as_ref(), &there, lost)
            }
            (Step::Merge, Some(here), Some(there)) => self.merge(name, &here, &there),
            (Step::Give, here, _) => self.give(name, here.as_ref(), None),
            _ => Ok(()),
        }
    }

    /// The content that `written` names; `None`: it was deleted.
    pub(super) fn content(&self, written: &Written) -> Done<Option<Vec<u8>>> {
        let Some(sha) = &written.sha else {
            return Ok(None);
        };
        let content = self.stock.get(sha);
        content.map(Some).ok_or_else(|| {
            Later::Wants(Want {
                sha: sha.clone(),
                size: written.size,
                by: written.at.by.clone(),
            })
        })
    }

    /// What this machine has at `name`.
    pub(super) fn mine(&self, name: &str) -> Done<Vec<u8>> {
        let mine = self.stock.place.content(name)?;
        mine.ok_or_else(|| Later::Hindered(io::Error::other("it was deleted a moment ago")))
    }

    pub(super) fn take(
        &mut self,
        name: &str,
        here: Option<&Local>,
        there: &Written,
        lost: bool,
    ) -> Done<()> {
        let content = self.content(there)?;
        if lost {
            let mine = self.mine(name)?;
            self.lay_beside(name, &mine, &self.me.clone())?;
        }
        if let Some(content) = &content {
            self.stock.place.put(name, there, content)?;
            if here.is_none() {
                self.known.came.insert(name.to_owned());
            }
        } else {
            self.stock.place.remove(name)?;
            self.known.came.remove(name);
        }
        self.settled.took += 1;
        self.agree(name, there)
    }

    fn end(mut self) -> (Known, Settled) {
        let root = self.stock.place.root.clone();
        self.known
            .beside
            .retain(|one| root.join(&one.file).exists());
        let agreed = self.known.agreed.iter();
        let bases = agreed.filter(|(name, _)| is_put_together(name));
        let bases = bases.flat_map(|(_, one)| one.before.iter().chain(&one.sha));
        let mut kept: BTreeSet<String> = bases.cloned().collect();
        // Another machine may still fetch the one that this replaces.
        kept.extend(super::named(&self.held.entries));
        match self.stock.keep(&self.known.list.sealed().1) {
            Ok(list) => kept.extend([list]),
            Err(why) => self
                .settled
                .hindered
                .push(format!("the list of the shared files: {why}")),
        }
        self.stock.keep_only(&kept);
        self.settled.beside.clone_from(&self.known.beside);
        self.settled.stock = Some(Arc::new(self.stock));
        (self.known, self.settled)
    }
}
