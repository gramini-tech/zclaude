//! The files that a call changes: put on the disk, and shown as they were and are.

use std::path::{Path, PathBuf};

use super::super::{Cx, Done, notebook};
use super::broken::broken;
use crate::native::files;
use crate::session::block::{Block, Ref};
use crate::session::event::{Touched, Was};

/// A file that a call changes.
pub(super) struct Changed {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) was: Option<Vec<u8>>,
    pub(super) now: Option<Vec<u8>>,
    pub(super) news: Option<String>,
}

/// Said where a cell was changed that had run.
const RUN_LOST: &str = "the output and the count of a changed cell are cleared, as they were of its old code. That is right; leave them so.";

impl Changed {
    fn has_lost_a_run(&self) -> bool {
        let both = self.was.as_ref().zip(self.now.as_ref());
        both.is_some_and(|(was, now)| notebook::has_lost_a_run(&self.path, was, now))
    }

    pub(super) fn texts(&self) -> (String, String) {
        let text = |bytes: Option<&Vec<u8>>| {
            String::from_utf8_lossy(bytes.map_or(&[], Vec::as_slice)).into_owned()
        };
        (text(self.was.as_ref()), text(self.now.as_ref()))
    }

    /// What is to be known of it beside the change itself.
    fn notes(&self) -> impl Iterator<Item = Block> {
        let (old, new) = self.texts();
        let news = self.news.as_ref();
        let news =
            news.map(|lines| format!("{} had been changed since you read it:\n{lines}", self.name));
        let lost = self.has_lost_a_run();
        let lost = lost.then(|| format!("{}: {RUN_LOST}", self.name));
        let broken = broken(&self.path, &old, &new);
        let broken = broken.map(|why| format!("{}: {why}", self.name));
        let all = [news, lost, broken].into_iter().flatten();
        all.map(Block::text)
    }

    /// The change as it is shown, with both states kept.
    pub(super) fn kept(&self, cx: &Cx) -> (Block, Touched) {
        let keep = |bytes: Option<&Vec<u8>>| match bytes {
            None => Was::Absent,
            Some(bytes) => cx.piles.keep(bytes).map_or(Was::Lost, Was::Kept),
        };
        let (before, after) = (keep(self.was.as_ref()), keep(self.now.as_ref()));
        let pile = |was: &Was| match was {
            Was::Kept(pile) => Some(pile.clone()),
            _ => None,
        };
        let (old, new) = self.texts();
        let (added, removed) = files::counts(&old, &new);
        let block = Block::Diff {
            file: Ref::File {
                path: self.name.clone(),
                line: None,
            },
            before: pile(&before),
            after: pile(&after),
            added,
            removed,
        };
        let touched = Touched {
            path: self.name.clone(),
            before,
            after,
        };
        (block, touched)
    }
}

/// Every file, or, when one cannot be written, none.
fn on_disk(changed: &[Changed]) -> Result<(), String> {
    let put = |path: &Path, bytes: Option<&Vec<u8>>| match bytes {
        Some(bytes) => files::write(path, bytes),
        None => files::remove(path),
    };
    for (n, one) in changed.iter().enumerate() {
        if let Err(error) = put(&one.path, one.now.as_ref()) {
            for before in changed.iter().take(n) {
                let _ = put(&before.path, before.was.as_ref());
            }
            return Err(format!("{}: {error}", one.name));
        }
    }
    Ok(())
}

/// Put it on the disk and say what was changed.
pub(super) fn write(changed: &[Changed], cx: &Cx) -> Result<Done, String> {
    // A path was looked up again since the gate saw it: a link may be in its place now.
    if let Some(one) = changed.iter().find(|one| !cx.cleared.holds(&one.path)) {
        return Err(format!("{} leads somewhere else than before.", one.name));
    }
    on_disk(changed)?;
    let mut done = Done::ok(vec![]);
    for one in changed {
        cx.files.saw(&one.path);
        let (block, touched) = one.kept(cx);
        done.shown.push(block);
        done.touched.push(touched);
        done.shown.extend(one.notes());
    }
    Ok(done)
}
