//! The one place the child's output is changed on its way to the terminal.
//!
//! The host keeps the terminal's bottom row for its bar and tells the child the
//! screen is one row shorter. Everything the child writes goes to the real
//! terminal untouched, so the terminal's own scrollback, selection, links and
//! keyboard protocols keep working, except the few sequences that would put the
//! bar row inside the child's scrolling region or wipe it:
//!
//! - a scrolling region (DECSTBM, `CSI t;b r`) is clamped to the child's rows,
//!   and a reset (`CSI r`) becomes the child's full height, never the terminal's;
//! - switching screens (`CSI ? 1049/1047/47 h|l`), a full reset (`ESC c`) and a
//!   soft reset (`CSI ! p`) drop the region, so it is set again right after;
//! - erasing the display (`CSI J`, any parameter) can reach the bar row, so the
//!   bar is marked for a redraw.
//!
//! The scanner keeps state across chunks, since a sequence can be split between
//! two reads. Nothing here knows anything about the program it filters: only
//! terminal protocol, which does not change with the program's releases.

/// What the host must do after passing a chunk on.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct After {
    /// The bar row may have been erased: draw it again.
    pub redraw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Csi,
}

/// Passes the child's output on, rewriting what would break the bar row.
#[derive(Debug)]
pub struct Filter {
    /// The child's rows: the terminal's minus the bar.
    rows: u16,
    state: State,
    /// The CSI sequence being read, from its `ESC`.
    pending: Vec<u8>,
    /// Inside a synchronized-output frame (`CSI ? 2026 h`): redraws wait for its end.
    in_frame: bool,
    /// Continuation bytes still owed by a UTF-8 character begun in the last read.
    utf8_owed: u8,
}

/// The longest CSI sequence held back; anything longer is passed on as it is.
const PENDING_LIMIT: usize = 64;

impl Filter {
    #[must_use]
    pub fn new(rows: u16) -> Self {
        Self {
            rows: rows.max(1),
            state: State::Ground,
            pending: Vec::new(),
            in_frame: false,
            utf8_owed: 0,
        }
    }

    /// Whether what was passed on so far ends cleanly: outside any escape
    /// sequence and synchronized frame, and not halfway through a UTF-8
    /// character. Only then may the host write its own bytes in between.
    #[must_use]
    pub fn at_rest(&self) -> bool {
        self.state == State::Ground && self.utf8_owed == 0 && !self.in_frame
    }

    /// The child's height changed (the terminal was resized).
    pub fn set_rows(&mut self, rows: u16) {
        self.rows = rows.max(1);
    }

    /// Whether the child is in the middle of a synchronized frame.
    #[cfg(test)]
    #[must_use]
    pub fn in_frame(&self) -> bool {
        self.in_frame
    }

    /// The child's scrolling region: its full height, which leaves the bar row out.
    /// Setting a region moves the cursor to the top left.
    #[must_use]
    pub fn region(&self) -> Vec<u8> {
        format!("\x1b[1;{}r", self.rows).into_bytes()
    }

    /// The region set again in the middle of the child's output, the cursor kept where
    /// it was: after a screen switch (whose own save slot it just used) or a soft reset,
    /// neither of which moves the cursor itself.
    fn region_in_place(&self) -> Vec<u8> {
        let mut out = b"\x1b7".to_vec();
        out.extend_from_slice(&self.region());
        out.extend_from_slice(b"\x1b8");
        out
    }

    /// Pass `input` on into `out`, rewriting as above.
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) -> After {
        let mut after = After::default();
        for &byte in input {
            match self.state {
                State::Ground => {
                    if byte == 0x1b {
                        self.state = State::Escape;
                        self.pending.clear();
                        self.pending.push(byte);
                    } else {
                        self.count_utf8(byte);
                        out.push(byte);
                    }
                }
                State::Escape => {
                    self.pending.push(byte);
                    match byte {
                        b'[' => self.state = State::Csi,
                        b'c' => {
                            // A full reset: the region and the bar go with it.
                            out.extend_from_slice(&self.pending);
                            out.extend_from_slice(&self.region());
                            after.redraw = true;
                            self.state = State::Ground;
                        }
                        _ => {
                            out.extend_from_slice(&self.pending);
                            self.state = State::Ground;
                        }
                    }
                }
                State::Csi => {
                    self.pending.push(byte);
                    if (0x40..=0x7e).contains(&byte) {
                        let sequence = std::mem::take(&mut self.pending);
                        after.redraw |= self.finish(&sequence, out);
                        self.state = State::Ground;
                    } else if self.pending.len() > PENDING_LIMIT {
                        out.extend_from_slice(&self.pending);
                        self.pending.clear();
                        self.state = State::Ground;
                    }
                }
            }
        }
        after
    }

    /// Follow UTF-8: a lead byte says how many continuation bytes follow.
    fn count_utf8(&mut self, byte: u8) {
        self.utf8_owed = match byte {
            0x80..=0xbf => self.utf8_owed.saturating_sub(1),
            0xc0..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf7 => 3,
            _ => 0,
        };
    }

    /// One whole CSI sequence (`ESC [ ... final`): passed on, rewritten, or followed by the region.
    fn finish(&mut self, sequence: &[u8], out: &mut Vec<u8>) -> bool {
        let (Some(&last), Some(body)) = (
            sequence.last(),
            sequence.get(2..sequence.len().saturating_sub(1)),
        ) else {
            out.extend_from_slice(sequence);
            return false;
        };
        let private = body.first() == Some(&b'?');
        match (last, private) {
            (b'r', false) if body.iter().all(|c| c.is_ascii_digit() || *c == b';') => {
                out.extend_from_slice(&self.clamped_region(body));
                false
            }
            (b'h' | b'l', true) => {
                out.extend_from_slice(sequence);
                let modes: Vec<&[u8]> = body
                    .get(1..)
                    .unwrap_or_default()
                    .split(|c| *c == b';')
                    .collect();
                if modes.contains(&&b"2026"[..]) {
                    self.in_frame = last == b'h';
                }
                let screen = modes
                    .iter()
                    .any(|mode| matches!(*mode, b"1049" | b"1047" | b"47"));
                if screen {
                    out.extend_from_slice(&self.region_in_place());
                }
                screen
            }
            (b'p', false) if body == b"!" => {
                out.extend_from_slice(sequence);
                out.extend_from_slice(&self.region_in_place());
                true
            }
            (b'J', false) => {
                out.extend_from_slice(sequence);
                true
            }
            _ => {
                out.extend_from_slice(sequence);
                false
            }
        }
    }

    /// The child's DECSTBM with its bottom kept inside the child's rows; a reset is its full height.
    fn clamped_region(&self, body: &[u8]) -> Vec<u8> {
        let text = std::str::from_utf8(body).unwrap_or("");
        let mut parts = text
            .split(';')
            .map(|part| part.parse::<u16>().ok().filter(|value| *value > 0));
        let top = parts.next().flatten().unwrap_or(1);
        let bottom = parts.next().flatten().unwrap_or(self.rows).min(self.rows);
        if top >= bottom {
            return self.region();
        }
        format!("\x1b[{top};{bottom}r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(filter: &mut Filter, input: &[u8]) -> (Vec<u8>, After) {
        let mut out = Vec::new();
        let after = filter.push(input, &mut out);
        (out, after)
    }

    #[test]
    fn passes_ordinary_output_and_sequences_untouched() {
        let mut filter = Filter::new(23);
        let input = b"hello \x1b[31mred\x1b[0m \x1b[2K\x1b[10;5H\x1b]8;;https://x\x07link";
        let (out, after) = run(&mut filter, input);
        assert_eq!(out, input);
        assert!(!after.redraw);
    }

    #[test]
    fn keeps_the_childs_region_off_the_bar_row() {
        let mut filter = Filter::new(23);
        assert_eq!(
            run(&mut filter, b"\x1b[r").0,
            b"\x1b[1;23r",
            "a reset is the child's full height"
        );
        assert_eq!(
            run(&mut filter, b"\x1b[5;40r").0,
            b"\x1b[5;23r",
            "a bottom past the child's rows is clamped"
        );
        assert_eq!(
            run(&mut filter, b"\x1b[2;10r").0,
            b"\x1b[2;10r",
            "one inside is kept"
        );
        assert_eq!(
            run(&mut filter, b"\x1b[30;40r").0,
            b"\x1b[1;23r",
            "one wholly below is the full height"
        );
    }

    #[test]
    fn sets_the_region_again_after_a_screen_switch_or_a_reset_and_redraws() {
        let mut filter = Filter::new(23);
        let (out, after) = run(&mut filter, b"\x1b[?1049h");
        assert_eq!(
            out, b"\x1b[?1049h\x1b7\x1b[1;23r\x1b8",
            "the cursor kept where the switch left it"
        );
        assert!(after.redraw);
        let (out, after) = run(&mut filter, b"\x1bc");
        assert_eq!(out, b"\x1bc\x1b[1;23r");
        assert!(after.redraw);
        let (out, _) = run(&mut filter, b"\x1b[!p");
        assert_eq!(out, b"\x1b[!p\x1b7\x1b[1;23r\x1b8");
    }

    #[test]
    fn redraws_after_an_erase_of_the_display() {
        let mut filter = Filter::new(23);
        for input in [&b"\x1b[J"[..], b"\x1b[0J", b"\x1b[2J", b"\x1b[3J"] {
            let (out, after) = run(&mut filter, input);
            assert_eq!(out, input);
            assert!(after.redraw, "{input:?}");
        }
    }

    #[test]
    fn follows_synchronized_frames_and_private_modes_it_does_not_own() {
        let mut filter = Filter::new(23);
        let (out, after) = run(&mut filter, b"\x1b[?2026h\x1b[?25l");
        assert_eq!(out, b"\x1b[?2026h\x1b[?25l");
        assert!(filter.in_frame());
        assert!(!after.redraw);
        run(&mut filter, b"\x1b[?2026l");
        assert!(!filter.in_frame());
        assert_eq!(
            run(&mut filter, b"\x1b[?1r").0,
            b"\x1b[?1r",
            "a private `r` (restore mode) is not a region"
        );
    }

    #[test]
    fn handles_a_sequence_split_across_reads() {
        let mut filter = Filter::new(23);
        let (first, _) = run(&mut filter, b"abc\x1b[");
        assert_eq!(first, b"abc", "the start of a sequence waits for the rest");
        let (second, _) = run(&mut filter, b"5;99r");
        assert_eq!(second, b"\x1b[5;23r");
    }

    #[test]
    fn is_at_rest_only_between_whole_characters_and_sequences() {
        let mut filter = Filter::new(23);
        let rule = "─".as_bytes();
        run(&mut filter, &rule[..1]);
        assert!(!filter.at_rest(), "halfway through a character");
        run(&mut filter, &rule[1..]);
        assert!(filter.at_rest());
        run(&mut filter, b"\x1b[3");
        assert!(!filter.at_rest(), "halfway through a sequence");
        run(&mut filter, b"1m\x1b[?2026h");
        assert!(!filter.at_rest(), "inside a frame");
        run(&mut filter, b"\x1b[?2026l");
        assert!(filter.at_rest());
    }

    #[test]
    fn follows_a_resize() {
        let mut filter = Filter::new(23);
        filter.set_rows(39);
        assert_eq!(run(&mut filter, b"\x1b[r").0, b"\x1b[1;39r");
    }
}
