//! A file that was changed on two machines.

use std::io;

use super::beside::lay;
use super::list::{At, Written, hash};
use super::merge::{Sides, merged};
use super::scan::Local;
use super::steps::{Done, Round};

impl Round<'_> {
    fn base(&self, name: &str, there: &Written) -> Option<Vec<u8>> {
        let agreed = self.known.agreed.get(name)?;
        self.stock.get(agreed.base(there)?)
    }

    /// One version is made of both, or the later one stays and the other lies beside it.
    pub(super) fn merge(&mut self, name: &str, here: &Local, there: &Written) -> Done<()> {
        let theirs = self.content(there)?.unwrap_or_default();
        let ours = self.mine(name)?;
        let theirs_is_later = there.edited_ms > here.edited_ms;
        let base = self.base(name, there);
        let sides = Sides {
            base: base.as_deref(),
            ours: &ours,
            theirs: &theirs,
            theirs_is_later,
        };
        let done = merged(name, &sides);
        let mut over = None;
        if done.is_lossy && theirs_is_later {
            self.lay_beside(name, &ours, &self.me.clone())?;
        } else if done.is_lossy {
            self.lay_beside(name, &theirs, &there.at.by)?;
            over = Some(there.at.clone());
        }
        if done.content == theirs {
            self.take(name, Some(here), there, false)
        } else if done.content == ours {
            self.give(name, Some(here), over)
        } else {
            self.give_new(name, here, &done.content, over)
        }
    }

    /// Put `content`, which is new to both, here and into the list.
    fn give_new(&mut self, name: &str, here: &Local, content: &[u8], over: Option<At>) -> Done<()> {
        let now = Local {
            sha: hash(content),
            size: content.len() as u64,
            is_link: false,
            edited_ms: self.now_ms,
            ..here.clone()
        };
        let written = self.written(name, Some(&now), None);
        self.stock.place.put(name, &written, content)?;
        self.settled.took += 1;
        self.give(name, Some(&now), over)
    }

    /// Lay the version that the machine `of` has beside the file.
    pub(super) fn lay_beside(&mut self, name: &str, content: &[u8], of: &str) -> io::Result<()> {
        let member = self.held.entries.member(of);
        let label = member.map_or_else(|| "another".to_owned(), |member| member.label);
        let one = lay(&self.stock.place, name, content, &label, self.now_ms)?;
        tracing::warn!(file = %one.name, beside = %one.file, "changed on two machines; both are kept");
        self.known.beside.push(one);
        Ok(())
    }
}
