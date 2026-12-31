//! A session made out of the beginning of another one.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use super::event::Event;
use super::ids::SessionId;
use super::log::{LOG, LogError, dir_of, make_private, private};
use super::pile::Piles;
use super::posted::Posted;
use crate::model::paths::Home;

/// Make session `id` out of `events`, which another one's log starts with, and of the piles that
/// they name.
pub fn write(home: &Home, id: &SessionId, events: &[Event], piles: &Piles) -> Result<(), LogError> {
    let dir = dir_of(home, id)?;
    make_private(&dir)?;
    copy_piles(piles.folder(), Piles::of(&dir).folder())?;
    write_log(&dir, events)?;
    // The person has heard it from the other one.
    Posted::pass_over(&dir, events.len() as u64)?;
    Ok(())
}

/// A pile keeps what it holds once it is named, so both sessions may have the same file.
fn copy_piles(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    make_private(to)?;
    for pile in fs::read_dir(from)? {
        let pile = pile?;
        let at = to.join(pile.file_name());
        // Hidden ones are the folder's own notes, which are written again.
        let is_note = pile.file_name().to_string_lossy().starts_with('.');
        if is_note || fs::hard_link(pile.path(), &at).is_err() {
            fs::copy(pile.path(), &at)?;
        }
    }
    Ok(())
}

/// It has its own name only when all of it is there.
fn write_log(dir: &Path, events: &[Event]) -> io::Result<()> {
    let mut text = Vec::new();
    for event in events {
        serde_json::to_writer(&mut text, event)?;
        text.push(b'\n');
    }
    let staged = dir.join(".log");
    let mut file = private(&staged)?;
    file.write_all(&text)?;
    file.sync_all()?;
    fs::rename(&staged, dir.join(LOG))
}
