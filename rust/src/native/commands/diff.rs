//! `/diff`: every file that the session and its children have changed, as one change.

use super::{At, Shown};
use crate::native::files::counts;
use crate::native::team;
use crate::native::undo::{self, Side};
use crate::session::block::{Block, Ref};
use crate::session::event::Event;
use crate::session::pile::Piles;
use crate::session::reading::live;

/// What became of a file, `None` where it is as it was. What it was may not have been kept.
fn change(
    path: &str,
    first: Side<'_>,
    last: Side<'_>,
    piles: &Piles,
) -> Result<Option<Block>, String> {
    let (Some(before), Some(after)) = (undo::bytes(first), undo::bytes(last)) else {
        return Err(format!("{path}: what it was is not kept"));
    };
    if before == after {
        return Ok(None);
    }
    // What a child kept is in its own folder: here it is in this session's.
    let keep = |bytes: &Option<Vec<u8>>| bytes.as_ref().and_then(|b| piles.keep(b).ok());
    let text = |bytes: &Option<Vec<u8>>| {
        String::from_utf8_lossy(bytes.as_deref().unwrap_or_default()).into_owned()
    };
    let (added, removed) = counts(&text(&before), &text(&after));
    Ok(Some(Block::Diff {
        file: Ref::File {
            path: path.to_owned(),
            line: None,
        },
        before: keep(&before),
        after: keep(&after),
        added,
        removed,
    }))
}

pub fn diff(at: &At, _: &str) -> Shown {
    let events = at.events()?;
    let piles = &at.cx.piles;
    let now: Vec<Event> = live(&events).into_iter().cloned().collect();
    let theirs = team::logs_since(&at.cx.journal, &now);
    let by_children = theirs.logs.iter();
    let by_children = by_children.flat_map(|(log, piles)| undo::changes(log, piles));
    let changes = undo::changes(&now, piles).chain(by_children).collect();
    let mut blocks = Vec::new();
    let mut unread = theirs.unread.clone();
    for (path, (first, last)) in undo::spans(changes) {
        match change(path, first, last, piles) {
            Ok(block) => blocks.extend(block),
            Err(why) => unread.push(why),
        }
    }
    if !unread.is_empty() {
        blocks.push(Block::text(format!("Not shown: {}.", unread.join("; "))));
    }
    if blocks.is_empty() {
        let none = "This session has changed no file, or each is as it was.";
        blocks.push(Block::text(none));
    }
    Ok(blocks)
}
