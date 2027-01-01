//! What a terminal has drawn: the last of it as it came, and the screen as it stands.

use std::collections::VecDeque;
use std::num::NonZeroU16;

use crate::native::keep::pty::Answers;
use crate::wire::made::Size;

/// So much is held as it came, for a page that was away.
const HELD: usize = 1 << 20;
/// A page that lacks more than this is shown the screen as it stands.
pub(super) const BEHIND: u64 = 256 << 10;
const PIECE: usize = 64 << 10;

pub(super) struct Drawing {
    held: VecDeque<u8>,
    /// How many bytes were ever drawn.
    end: u64,
    screen: vt100::Parser<Answers>,
}

/// The next that a page is shown.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Next {
    /// The number of the byte after it.
    pub end: u64,
    pub drawn: Vec<u8>,
    /// It takes the place of all that was there.
    pub anew: bool,
}

const fn whole(n: u32) -> NonZeroU16 {
    let n = if n > 1000 { 1000 } else { n };
    #[expect(clippy::cast_possible_truncation, reason = "it is no larger than 1000")]
    match NonZeroU16::new(n as u16) {
        Some(n) => n,
        None => NonZeroU16::MIN,
    }
}

/// The size that a terminal gets: columns and rows.
pub(super) const fn fit(size: Size) -> (NonZeroU16, NonZeroU16) {
    (whole(size.cols), whole(size.rows))
}

impl Drawing {
    pub(super) fn new(size: Size) -> Self {
        let (cols, rows) = fit(size);
        Self {
            held: VecDeque::new(),
            end: 0,
            screen: vt100::Parser::new_with_callbacks(rows, cols, 0, Answers::default()),
        }
    }

    pub(super) const fn end(&self) -> u64 {
        self.end
    }

    pub(super) fn is_now(&mut self, size: Size) {
        let (cols, rows) = fit(size);
        self.screen.set_size(rows, cols);
    }

    /// Something was drawn. What the terminal answers to the program.
    pub(super) fn draws(&mut self, piece: &[u8]) -> Vec<u8> {
        self.held.extend(piece);
        let over = self.held.len().saturating_sub(HELD);
        self.held.drain(..over);
        self.end += piece.len() as u64;
        self.screen.process(piece);
        std::mem::take(&mut self.screen.callbacks_mut().0)
    }

    /// What a page is shown that has everything before byte `at`; `None` where that is all.
    pub(super) fn after(&self, at: u64) -> Option<Next> {
        let lacks = self.end.checked_sub(at);
        let lacks = lacks.filter(|lacks| *lacks <= BEHIND.min(self.held.len() as u64));
        let Some(lacks) = lacks else {
            return Some(self.anew());
        };
        let lacks = usize::try_from(lacks).unwrap_or_default();
        let from = self.held.len() - lacks;
        let drawn: Vec<u8> = self.held.range(from..).take(PIECE).copied().collect();
        (!drawn.is_empty()).then(|| Next {
            end: at + drawn.len() as u64,
            drawn,
            anew: false,
        })
    }

    fn anew(&self) -> Next {
        let screen = self.screen.screen();
        // The other screen, which a program that fills it leaves again at its end.
        let other = if screen.alternate_screen() {
            "\x1b[?1049h"
        } else {
            ""
        };
        Next {
            end: self.end,
            drawn: format!("{other}{}", screen.state_formatted()).into_bytes(),
            anew: true,
        }
    }

    /// The last of it as it came, no more than `most` bytes.
    pub(super) fn last(&self, most: usize) -> Vec<u8> {
        let from = self.held.len().saturating_sub(most);
        self.held.range(from..).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size { cols: 20, rows: 4 };

    fn text(next: &Next) -> String {
        let mut seen = vt100::Parser::new(whole(SIZE.rows), whole(SIZE.cols), 0);
        seen.process(&next.drawn);
        seen.screen().contents()
    }

    #[test]
    fn a_page_gets_what_it_lacks_and_the_screen_once_that_is_too_much() {
        let mut drawing = Drawing::new(SIZE);
        assert_eq!(drawing.after(0), None);
        drawing.draws(b"one\r\n");
        drawing.draws(b"two");
        let next = drawing.after(5).unwrap();
        assert_eq!((next.end, &*next.drawn, next.anew), (8, &b"two"[..], false));
        assert_eq!(drawing.after(8), None);

        let line = [b'.'; 1024];
        for _ in 0..=BEHIND / 1024 {
            drawing.draws(&line);
        }
        drawing.draws(b"\x1b[2J\x1b[Hhere it stands");
        let next = drawing.after(8).unwrap();
        assert!(next.anew && next.end == drawing.end());
        assert_eq!(text(&next), "here it stands");
        let recent = drawing.after(drawing.end() - 14).unwrap();
        assert_eq!(recent.drawn, b"here it stands");
        // One that knows more than there is has seen another terminal.
        assert!(drawing.after(drawing.end() + 1).unwrap().anew);
    }

    #[test]
    fn no_more_is_held_than_a_megabyte() {
        let mut drawing = Drawing::new(SIZE);
        for _ in 0..3 {
            drawing.draws(&vec![b'x'; HELD / 2 + 1]);
        }
        assert_eq!(drawing.held.len(), HELD);
        assert_eq!(drawing.last(3), b"xxx");
    }

    #[test]
    fn what_programs_ask_is_answered_once_however_often_it_is_shown() {
        let mut drawing = Drawing::new(SIZE);
        assert_eq!(drawing.draws(b"ab\x1b[6n"), b"\x1b[1;3R");
        assert_eq!(drawing.after(0).unwrap().drawn, b"ab\x1b[6n");
        assert_eq!(drawing.draws(b"c"), b"");
    }
}
