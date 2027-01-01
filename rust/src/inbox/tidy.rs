//! What this machine need not keep of the chat. Nothing that was said goes: cards that newer ones
//! stand for, files that no post shows, and the oldest pictures as long as they lie in Firestore.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use super::books::{Books, month};
use super::chat::Chat;
use super::room::{Place, Writer};
use crate::model::store::there;
use crate::model::time::{now_ms, of_file};
use crate::session::ids::PileId;

/// How much of the disk the chat may take before pictures and files go.
pub const ROOM: u64 = 2 << 30;
/// A picture is here for some time before the message that shows it is sent.
const UNSENT_MS: i64 = 24 * 60 * 60 * 1000;

/// A picture or a file on this disk.
struct Held {
    pile: PileId,
    bytes: u64,
    since_ms: i64,
}

impl Chat {
    /// The pictures and files that are here, the oldest first.
    fn held(&self) -> io::Result<Vec<Held>> {
        let all = there(std::fs::read_dir(self.piles().folder()))?;
        let mut held = Vec::new();
        for file in all.into_iter().flatten() {
            let file = file?;
            let name = file.file_name().into_string().map(PileId);
            let is = file.metadata()?;
            held.extend(name.ok().map(|pile| Held {
                pile,
                bytes: is.len(),
                since_ms: is.modified().map(of_file).unwrap_or_default(),
            }));
        }
        held.sort_by_key(|held| held.since_ms);
        Ok(held)
    }

    /// Take away what nobody will look for: old cards of the months that are over, and files that no
    /// post shows. How much it all takes then.
    ///
    /// # Errors
    ///
    /// The disk did not let it go.
    pub fn tidies(&self) -> io::Result<u64> {
        let now = now_ms();
        self.books().drops_old_cards(&month(now.unsigned_abs()))?;
        let is_new = |held: &Held| now - held.since_ms < UNSENT_MS;
        let mut bytes = self.bytes();
        for held in self.held()? {
            if is_new(&held) || self.books().piles.contains_key(&held.pile) {
                bytes += held.bytes;
            } else {
                std::fs::remove_file(self.piles().folder().join(&held.pile.0))?;
            }
        }
        Ok(bytes)
    }

    /// Take away the oldest pictures and files until `over` bytes are free, but only those that lie
    /// elsewhere as well.
    ///
    /// # Errors
    ///
    /// The disk did not let them go.
    pub fn lets_go(&self, over: u64, is_elsewhere: impl Fn(&PileId) -> bool) -> io::Result<()> {
        let mut left = over;
        let held = self.held()?.into_iter();
        for held in held.filter(|held| is_elsewhere(&held.pile)) {
            if left == 0 {
                break;
            }
            std::fs::remove_file(self.piles().folder().join(&held.pile.0))?;
            left = left.saturating_sub(held.bytes);
        }
        Ok(())
    }
}

impl Books {
    /// Take the cards out that newer ones stand for, of all books that were begun before the month
    /// `now`: in the one that is written they would be taken out again and again.
    fn drops_old_cards(&mut self, now: &str) -> io::Result<()> {
        let is_over = |place: &Place| month(place.writer.born).as_str() < now;
        let mut places: BTreeMap<Arc<Writer>, BTreeSet<u64>> = BTreeMap::new();
        for room in self.rooms.values_mut() {
            for place in room.drops_old_cards(is_over) {
                places.entry(place.writer).or_default().insert(place.n);
            }
        }
        for (writer, old) in places {
            let book = self.all.get_mut(&*writer);
            book.map(|book| book.take_out(|n| old.contains(&n)))
                .transpose()?;
        }
        Ok(())
    }
}
