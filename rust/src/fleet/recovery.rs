//! How a fleet is opened when none of its machines is there: by a passphrase. It locks a key that
//! the store is sealed to like a machine's, and that lets a new machine in.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

use super::age::{self, Identity, Recipient, Shut};
use super::entries::{Entries, Kind};
use super::keys::{Keys, Public};

/// A shorter passphrase is refused: whoever has the file can try as many as they like.
pub const SHORTEST: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    /// What the store is sealed to.
    key: String,
    /// What its signatures are checked with, and its id.
    pub line: Public,
    pub id: String,
    /// The private half, locked with the passphrase. The stock `age` program opens it too.
    pub locked: String,
}

/// The same words from every keyboard.
fn plain(words: &str) -> String {
    words.trim().nfkc().collect()
}

impl Recovery {
    /// A new key behind `words`; `None` where they are too few. It takes part of a second.
    #[must_use]
    pub fn new(words: &str) -> Option<Self> {
        let words = plain(words);
        let is_long = words.chars().count() >= SHORTEST;
        let identity = is_long.then(Identity::create)?.ok()?;
        let locked = age::lock(identity.to_text().as_bytes(), &words)?;
        let keys = Keys::from_identity(identity)?;
        Some(Self {
            key: keys.public.to_string(),
            line: keys.line,
            id: keys.id,
            locked: STANDARD.encode(locked),
        })
    }

    #[must_use]
    pub fn recipient(&self) -> Option<Recipient> {
        Recipient::from_text(&self.key)
    }
}

/// The key that was `locked` with `words`.
///
/// # Errors
///
/// Other words, or no such file.
pub fn unlock(locked: &str, words: &str) -> Result<Keys, Shut> {
    let file = STANDARD.decode(locked).map_err(|_| Shut::Malformed)?;
    let text = age::unlock(&file, &plain(words))?;
    let text = String::from_utf8(text).ok();
    let identity = text.and_then(|text| Identity::from_text(text.trim()));
    let keys = identity.and_then(Keys::from_identity);
    keys.ok_or(Shut::Malformed)
}

impl Entries {
    #[must_use]
    pub fn recovery(&self) -> Option<Recovery> {
        self.get(&Kind::Recovery.alone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_words_open_it_however_they_were_typed_and_no_others() {
        assert_eq!(Recovery::new("eleven char"), None);
        let made = Recovery::new("a cafe\u{301} at night").unwrap();
        let opened = unlock(&made.locked, " a caf\u{e9} at night\n").unwrap();
        assert_eq!((opened.id, opened.line), (made.id, made.line));
        let other = unlock(&made.locked, "a cafe at night");
        assert_eq!(other.err(), Some(Shut::Foreign));
    }
}
