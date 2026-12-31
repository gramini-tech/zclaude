//! What this machine writes into the list, and what it remembers of having agreed with it.

use std::collections::BTreeMap;

use super::decide::Agreed;
use super::list::{At, Written};
use super::scan::Local;
use super::steps::{Done, Round};
use super::which::is_put_together;

/// The versions of the machines other than `me` that are in one made of `there` and `agreed`.
fn knows(me: &str, there: Option<&Written>, agreed: Option<&Agreed>) -> BTreeMap<String, i64> {
    let mut all = there.map(|there| there.knows.clone()).unwrap_or_default();
    let there = there.map(|there| &there.at).into_iter();
    for at in there.chain(agreed.map(|agreed| &agreed.at)) {
        let ms = all.entry(at.by.clone()).or_insert(at.ms);
        *ms = at.ms.max(*ms);
    }
    all.remove(me);
    all
}

impl Round<'_> {
    /// Both have what `written` says.
    pub(super) fn agree(&mut self, name: &str, written: &Written) -> Done<()> {
        if is_put_together(name) && written.sha.is_some() {
            self.stock.keep(&self.mine(name)?)?;
        }
        let agreed = Agreed {
            at: written.at.clone(),
            sha: written.sha.clone(),
            before: Vec::new(),
        };
        self.known.agreed.insert(name.to_owned(), agreed);
        Ok(())
    }

    /// What was in the file before, as far as anybody asks for it.
    fn was(&self, name: &str, is_gone: bool) -> Option<String> {
        if is_put_together(name) {
            return self.known.agreed.get(name)?.sha.clone();
        }
        let before = self.known.list.0.get(name)?;
        before.sha.clone().filter(|_| is_gone)
    }

    pub(super) fn written(&self, name: &str, here: Option<&Local>, over: Option<At>) -> Written {
        let before = self.known.list.0.get(name);
        let mode = here.and_then(|local| local.mode);
        Written {
            at: self.known.list.next(&self.me, self.now_ms),
            sha: here.map(|local| local.sha.clone()),
            was: self.was(name, here.is_none()),
            size: here.map_or(0, |local| local.size),
            mode: mode.or(before.map(|b| b.mode)).unwrap_or(0o644),
            is_link: here.is_some_and(|local| local.is_link),
            edited_ms: here.map_or(self.now_ms, |local| local.edited_ms.min(self.now_ms)),
            over,
            knows: knows(&self.me, before, self.known.agreed.get(name)),
        }
    }

    /// Write what this machine has into the list. `over`: the version that lost against it.
    pub(super) fn give(&mut self, name: &str, here: Option<&Local>, over: Option<At>) -> Done<()> {
        let written = self.written(name, here, over);
        let own = self.known.agreed.get(name).cloned();
        self.known.list.0.insert(name.to_owned(), written.clone());
        // It is this machine's own from now on.
        self.known.came.remove(name);
        self.agree(name, &written)?;
        if let Some(own) = own.filter(|_| is_put_together(name))
            && let Some(now) = self.known.agreed.get_mut(name)
        {
            now.before = own.and_before();
        }
        Ok(())
    }
}
