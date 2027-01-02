//! The lines of a book from its last one back, and what can be told of one before it is read as a
//! post: reading it costs a hundred times as much.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};

use memchr::{memchr, memmem, memrchr_iter};
use regex::bytes::Regex;

/// So much of a book is held at a time.
const PIECE: u64 = 1 << 20;
/// What a post with a card has in its line. Its words are made of figures, and stand nowhere as
/// they are said.
const CARD: &str = r#""what":"card""#;
const AT: &[u8] = br#""at_ms":"#;

/// The pieces of a book, the last one first, each of whole lines.
pub(super) struct FromTheEnd {
    file: File,
    left: u64,
    /// The end of a line that begins in the piece before.
    rest: Vec<u8>,
}

impl FromTheEnd {
    pub fn of(file: File) -> io::Result<Self> {
        let left = file.metadata()?.len();
        let rest = Vec::new();
        Ok(Self { file, left, rest })
    }

    fn before(&mut self) -> io::Result<Vec<u8>> {
        let size = self.left.min(PIECE);
        self.left -= size;
        self.file.seek(SeekFrom::Start(self.left))?;
        let mut piece = Vec::new();
        self.file.by_ref().take(size).read_to_end(&mut piece)?;
        piece.append(&mut self.rest);
        Ok(piece)
    }

    fn piece(&mut self) -> io::Result<Option<Vec<u8>>> {
        while self.left > 0 {
            let mut piece = self.before()?;
            if self.left == 0 {
                return Ok(Some(piece));
            }
            if let Some(end) = memchr(b'\n', &piece) {
                let whole = piece.split_off(end + 1);
                self.rest = piece;
                return Ok(Some(whole));
            }
            self.rest = piece;
        }
        Ok(None)
    }
}

impl Iterator for FromTheEnd {
    type Item = io::Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        self.piece().transpose()
    }
}

/// The lines of `piece`, the last one first.
pub(super) fn lines(piece: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut end = piece.len();
    let starts = memrchr_iter(b'\n', piece).map(|at| at + 1);
    let lines = starts.chain([0]).map(move |start| {
        let line = piece.get(start..end).unwrap_or_default();
        end = start;
        line.trim_ascii_end()
    });
    lines.filter(|line| !line.is_empty())
}

/// What a line has to hold for its post to be able to say some words.
pub(super) struct Holds(Vec<Regex>);

impl Holds {
    pub fn of(words: &[String]) -> Self {
        let all = words.iter().filter_map(|word| {
            // Other signs may be written in a book in another way than they are said.
            let plain = word.split(|c: char| !c.is_alphanumeric());
            let longest = plain.max_by_key(|part| part.len());
            let longest = longest.filter(|part| !part.is_empty())?;
            Regex::new(&format!("(?i:{longest})|{CARD}")).ok()
        });
        Self(all.collect())
    }

    /// Whether there can be such a post in `text`, a line or several.
    pub fn is_in(&self, text: &[u8]) -> bool {
        self.0.iter().all(|word| word.is_match(text))
    }
}

/// When the post of `line` was written; `None`: that is not said where it should be.
pub(super) fn at_ms(line: &[u8]) -> Option<u64> {
    let at = memmem::find(line, AT)? + AT.len();
    let digits = line.get(at..)?;
    let end = digits.iter().position(|byte| !byte.is_ascii_digit())?;
    std::str::from_utf8(digits.get(..end)?).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &[u8]) -> Vec<Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book");
        std::fs::write(&path, text).unwrap();
        let pieces = FromTheEnd::of(File::open(&path).unwrap()).unwrap();
        let pieces = pieces.map(Result::unwrap);
        let all = pieces.flat_map(|piece| lines(&piece).map(<[u8]>::to_vec).collect::<Vec<_>>());
        all.collect()
    }

    #[test]
    fn a_book_is_read_from_its_end_whatever_the_length_of_its_lines() {
        assert_eq!(read(b""), Vec::<Vec<u8>>::new());
        assert_eq!(read(b"a\n\nb\n"), [b"b", b"a"]);
        let piece = usize::try_from(PIECE).unwrap();
        let long = |byte: u8, len: usize| vec![byte; len];
        let all = [
            long(b'a', 3),
            long(b'b', piece * 2 + 5),
            long(b'c', piece - 1),
            long(b'd', 7),
        ];
        let mut back = read(&all.join(&b'\n'));
        back.reverse();
        let sizes = |all: &[Vec<u8>]| all.iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(sizes(&back), sizes(&all));
        assert!(back.iter().zip(&all).all(|(a, b)| a == b));
    }

    #[test]
    fn a_line_tells_when_it_was_written_and_whether_it_can_hold_the_words() {
        let line =
            br#"{"id":"a","at_ms":17,"what":"message","text":"The K\u00e4se \"Alp\" is OPEN"}"#;
        assert_eq!(at_ms(line), Some(17));
        assert_eq!(at_ms(b"{}"), None);
        let holds = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            Holds::of(&words)
        };
        assert!(holds(&["open", "\"alp\""]).is_in(line));
        assert!(holds(&["\"", ""]).is_in(line), "nothing to go by");
        assert!(!holds(&["open", "shut"]).is_in(line));
        assert!(holds(&["GRÜN"]).is_in("so grün".as_bytes()));
        assert!(holds(&["12"]).is_in(br#"{"what":"card"}"#), "a figure");
    }
}
