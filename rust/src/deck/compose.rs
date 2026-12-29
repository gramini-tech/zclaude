//! What the person types: the bytes of the terminal as keys and pastes, the key table, and the
//! composer, a draft of several lines with a history.

use std::time::{Duration, Instant};

use crate::host::keys::{self as host_keys, Piece};
use crate::ui::ansi::char_width;
use crate::ui::keys::{Key, Keypress, Line, Name, Parser};
use crate::ui::markdown::clean;

/// What was typed, one thing at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Key(Keypress),
    Paste(String),
    Menu,
    Suspend,
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// Bytes to inputs, across reads. The cutting is the host's (`host::keys::scan`), the key
/// names are the prompts' (`ui::keys::Parser`).
#[derive(Debug, Default)]
pub struct Decoder {
    in_paste: bool,
    pasted: Vec<u8>,
    held: Vec<u8>,
    parser: Parser,
}

fn escape() -> Input {
    Input::Key(Keypress {
        sequence: None,
        key: Key {
            name: Name::Escape,
            ctrl: false,
            meta: false,
            shift: false,
        },
    })
}

impl Decoder {
    pub fn feed(&mut self, text: &str) -> Vec<Input> {
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(text.as_bytes());
        let (pieces, held) = host_keys::scan(&data, &mut self.in_paste);
        self.held = held;
        let mut out = Vec::new();
        for piece in pieces {
            match piece {
                Piece::Text(bytes) | Piece::Sequence(bytes) => self.keys(&bytes, &mut out),
                Piece::Paste(bytes) => self.paste(&bytes, &mut out),
                Piece::Key(found) if found.release => {}
                Piece::Key(found) => out.push(match found.key {
                    host_keys::Key::Menu => Input::Menu,
                    host_keys::Key::Suspend => Input::Suspend,
                }),
            }
        }
        out
    }

    /// Nothing followed what was held back: it is what it looks like.
    pub fn idle(&mut self) -> Vec<Input> {
        let mut out = Vec::new();
        if !self.in_paste {
            let held = std::mem::take(&mut self.held);
            self.keys(&held, &mut out);
        }
        out
    }

    fn keys(&mut self, bytes: &[u8], out: &mut Vec<Input>) {
        // Escapes alone, one or several: the parser would wait for what never comes.
        if !bytes.is_empty() && bytes.iter().all(|b| *b == 0x1b) {
            out.extend(bytes.iter().map(|_| escape()));
            return;
        }
        let text = String::from_utf8_lossy(bytes);
        out.extend(self.parser.feed(&text).into_iter().map(Input::Key));
    }

    fn paste(&mut self, bytes: &[u8], out: &mut Vec<Input>) {
        self.pasted.extend_from_slice(bytes);
        if !self.pasted.ends_with(PASTE_END) {
            return;
        }
        let all = std::mem::take(&mut self.pasted);
        let inner = all.strip_prefix(PASTE_START).unwrap_or(&all);
        let inner = inner.strip_suffix(PASTE_END).unwrap_or(inner);
        let text = String::from_utf8_lossy(inner)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        out.push(Input::Paste(text));
    }
}

/// Where the keys go at this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Writing,
    /// A turn is running.
    Running,
    /// A question has the keys.
    Question,
}

/// What a key comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Send,
    NewLine,
    Up,
    Down,
    ClearDraft,
    ArmStop,
    Stop,
    /// Stop, and refuse the question that is open.
    StopDeny,
    ArmLeave,
    Leave,
    ToQuestion,
    ToComposer,
    /// The question's to read.
    Question,
    /// The composer's to read.
    Edit,
}

#[derive(Debug, Clone, Copy)]
pub struct Moment {
    pub focus: Focus,
    pub draft_empty: bool,
    /// A question waits, with or without the keys.
    pub asked: bool,
}

/// How long the second Esc or Ctrl-C counts as the second.
pub const TWICE: Duration = Duration::from_secs(2);

/// The key table, with what it remembers of the key before.
#[derive(Debug, Default)]
pub struct Table {
    esc: Option<Instant>,
    ctrl_c: Option<Instant>,
}

fn again(at: &mut Option<Instant>, now: Instant) -> bool {
    let second = at.is_some_and(|at| now.duration_since(at) < TWICE);
    *at = (!second).then_some(now);
    second
}

impl Table {
    /// Whether "stop? esc again" is to be shown.
    #[must_use]
    pub fn stop_armed(&self, now: Instant) -> bool {
        self.esc.is_some_and(|at| now.duration_since(at) < TWICE)
    }

    #[must_use]
    pub fn leave_armed(&self, now: Instant) -> bool {
        self.ctrl_c.is_some_and(|at| now.duration_since(at) < TWICE)
    }

    pub fn decide(&mut self, key: Key, at: Moment, now: Instant) -> Do {
        if key.ctrl && key.name == Name::Char('c') {
            self.esc = None;
            return match at.focus {
                Focus::Question => Do::StopDeny,
                Focus::Running => Do::Stop,
                Focus::Writing if again(&mut self.ctrl_c, now) => Do::Leave,
                Focus::Writing => Do::ArmLeave,
            };
        }
        self.ctrl_c = None;
        if key.name != Name::Escape {
            self.esc = None;
        }
        if key.ctrl && key.name == Name::Char('d') && at.draft_empty {
            return Do::Leave;
        }
        if at.focus == Focus::Question {
            return if key.name == Name::Escape {
                Do::ToComposer
            } else {
                Do::Question
            };
        }
        match key.name {
            Name::Return if !key.meta => Do::Send,
            // Alt-Enter, and the line feed that Ctrl-J sends.
            Name::Return | Name::Enter => Do::NewLine,
            Name::Up => Do::Up,
            Name::Down => Do::Down,
            Name::Tab if at.asked && at.draft_empty => Do::ToQuestion,
            Name::Escape if at.focus == Focus::Writing || !at.draft_empty => Do::ClearDraft,
            Name::Escape if again(&mut self.esc, now) => Do::Stop,
            Name::Escape => Do::ArmStop,
            _ => Do::Edit,
        }
    }
}

/// The draft: one text that may hold several lines, the cursor counted in characters, and the
/// prompts said before.
#[derive(Debug, Default, Clone)]
pub struct Composer {
    pub(super) line: Line,
    history: Vec<String>,
    /// Which of the history is shown; none while the draft is the person's own.
    at: Option<usize>,
    stash: String,
}

impl Composer {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.line.line
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.line.line.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        text.clone_into(&mut self.line.line);
        self.line.cursor = self.line.line.chars().count();
    }

    pub fn clear(&mut self) {
        self.line.clear();
        self.at = None;
    }

    /// The draft, which is then empty.
    pub fn take(&mut self) -> String {
        let text = self.line.line.clone();
        self.clear();
        text
    }

    /// Remember a prompt for Up.
    pub fn remember(&mut self, text: &str) {
        if !text.trim().is_empty() && self.history.last().is_none_or(|last| last != text) {
            self.history.push(text.to_owned());
        }
    }

    /// Put `text` in at the cursor, newlines and all (`Line::insert` would submit them).
    pub fn insert(&mut self, text: &str) {
        let byte = self.byte(self.line.cursor);
        let text: String = text
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        self.line.line.insert_str(byte, &text);
        self.line.cursor += text.chars().count();
    }

    /// A key that edits. Enter is not one: the table reads it first.
    pub fn edit(&mut self, keypress: &Keypress) {
        if !keypress.key.name.is_enter() {
            // Ctrl-C and Ctrl-D never get here with anything left to signal.
            let _ = self.line.write(keypress, Instant::now());
        }
    }

    fn byte(&self, cursor: usize) -> usize {
        self.line
            .line
            .char_indices()
            .nth(cursor)
            .map_or(self.line.line.len(), |(at, _)| at)
    }

    /// The logical lines as (first character, characters).
    fn lines(&self) -> Vec<(usize, usize)> {
        let mut from = 0;
        self.line
            .line
            .split('\n')
            .map(|line| {
                let count = line.chars().count();
                let here = (from, count);
                from += count + 1;
                here
            })
            .collect()
    }

    /// Up a line, and from the first line into the history.
    pub fn up(&mut self) {
        let lines = self.lines();
        let here = lines
            .iter()
            .rposition(|(from, _)| *from <= self.line.cursor);
        if let Some(n) = here.filter(|n| *n > 0)
            && let (Some((from, _)), Some((above, count))) = (lines.get(n), lines.get(n - 1))
        {
            self.line.cursor = above + (self.line.cursor - from).min(*count);
            return;
        }
        let next = match self.at {
            None => self.history.len().checked_sub(1),
            Some(at) => at.checked_sub(1),
        };
        let Some((next, text)) = next.and_then(|n| Some((n, self.history.get(n)?.clone()))) else {
            return;
        };
        if self.at.is_none() {
            self.stash.clone_from(&self.line.line);
        }
        self.at = Some(next);
        self.set(&text);
    }

    pub fn down(&mut self) {
        let lines = self.lines();
        let here = lines
            .iter()
            .rposition(|(from, _)| *from <= self.line.cursor);
        if let Some(n) = here
            && let (Some((from, _)), Some((below, count))) = (lines.get(n), lines.get(n + 1))
        {
            self.line.cursor = below + (self.line.cursor - from).min(*count);
            return;
        }
        let Some(at) = self.at else {
            return;
        };
        if let Some(text) = self.history.get(at + 1).cloned() {
            self.at = Some(at + 1);
            self.set(&text);
        } else {
            self.at = None;
            let text = std::mem::take(&mut self.stash);
            self.set(&text);
        }
    }

    /// The draft as rows of at most `columns` cells, `first` before the first and as many
    /// spaces before the others, at most `max` of them around the cursor; and where the cursor
    /// is as (row, cell). With `hidden`, the characters are dots.
    #[must_use]
    pub fn rows(
        &self,
        first: &str,
        columns: usize,
        max: usize,
        hidden: bool,
    ) -> (Vec<String>, (usize, usize)) {
        let pad: String = first.chars().map(|_| ' ').collect();
        let start = first.chars().map(char_width).sum::<usize>();
        let mut rows = vec![first.to_owned()];
        let mut used = start;
        let mut cursor = (0, start);
        for (n, c) in self.line.line.chars().enumerate() {
            if n == self.line.cursor {
                cursor = (rows.len() - 1, used);
            }
            if c == '\n' {
                rows.push(pad.clone());
                used = start;
                continue;
            }
            let shown = if hidden {
                "*".to_owned()
            } else {
                clean(&c.to_string())
            };
            let cells: usize = shown.chars().map(char_width).sum();
            if used + cells >= columns && used > start {
                rows.push(pad.clone());
                used = start;
                if n == self.line.cursor {
                    cursor = (rows.len() - 1, used);
                }
            }
            if let Some(row) = rows.last_mut() {
                row.push_str(&shown);
            }
            used += cells;
        }
        if self.line.cursor >= self.line.line.chars().count() {
            cursor = (rows.len() - 1, used);
        }
        let max = max.max(1);
        let skip = cursor.0.saturating_sub(max - 1);
        let rows = rows.into_iter().skip(skip).take(max).collect();
        (rows, (cursor.0 - skip, cursor.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<Input> {
        let mut decoder = Decoder::default();
        let mut all = decoder.feed(text);
        all.extend(decoder.idle());
        all
    }

    fn key(text: &str) -> Key {
        match keys(text).first() {
            Some(Input::Key(k)) => k.key,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_whole_key_table() {
        use Focus::{Question, Running, Writing};
        let enter = "\r";
        let cases: &[(&str, Focus, bool, Do)] = &[
            (enter, Writing, false, Do::Send),
            (enter, Running, false, Do::Send),
            (enter, Question, true, Do::Question),
            ("\x1b\r", Writing, false, Do::NewLine),
            ("\x1b\r", Running, false, Do::NewLine),
            ("\n", Writing, false, Do::NewLine),
            ("\x1b[A", Writing, true, Do::Up),
            ("\x1b[B", Running, true, Do::Down),
            ("\x1b[A", Question, true, Do::Question),
            ("\x1b", Writing, false, Do::ClearDraft),
            ("\x1b", Running, false, Do::ClearDraft),
            ("\x1b", Running, true, Do::ArmStop),
            ("\x1b", Question, true, Do::ToComposer),
            ("\x03", Writing, true, Do::ArmLeave),
            ("\x03", Running, true, Do::Stop),
            ("\x03", Question, true, Do::StopDeny),
            ("\x04", Writing, true, Do::Leave),
            ("\x04", Running, true, Do::Leave),
            ("\x04", Writing, false, Do::Edit),
            ("3", Writing, true, Do::Edit),
            ("3", Running, true, Do::Edit),
            ("3", Question, true, Do::Question),
            ("\t", Writing, true, Do::ToQuestion),
            ("\t", Writing, false, Do::Edit),
            ("x", Writing, false, Do::Edit),
        ];
        for (typed, focus, draft_empty, does) in cases {
            let at = Moment {
                focus: *focus,
                draft_empty: *draft_empty,
                asked: true,
            };
            let got = Table::default().decide(key(typed), at, Instant::now());
            assert_eq!(got, *does, "{typed:?} {focus:?}");
        }
    }

    #[test]
    fn twice_within_two_seconds_and_not_after() {
        let start = Instant::now();
        let writing = Moment {
            focus: Focus::Writing,
            draft_empty: true,
            asked: false,
        };
        let running = Moment {
            focus: Focus::Running,
            ..writing
        };
        let mut table = Table::default();
        assert_eq!(table.decide(key("\x03"), writing, start), Do::ArmLeave);
        assert!(table.leave_armed(start));
        let late = start + TWICE + Duration::from_millis(1);
        assert_eq!(table.decide(key("\x03"), writing, late), Do::ArmLeave);
        assert_eq!(table.decide(key("\x03"), writing, late), Do::Leave);
        assert_eq!(table.decide(key("\x1b"), running, start), Do::ArmStop);
        assert!(table.stop_armed(start));
        assert_eq!(table.decide(key("\x1b"), running, start), Do::Stop);
        assert_eq!(table.decide(key("\x1b"), running, start), Do::ArmStop);
        table.decide(key("a"), running, start);
        assert_eq!(
            table.decide(key("\x1b"), running, start),
            Do::ArmStop,
            "a key between breaks the pair"
        );
    }

    #[test]
    fn the_decoder_knows_menu_suspend_paste_and_two_escapes() {
        assert_eq!(keys("\x1d"), [Input::Menu]);
        assert_eq!(keys("\x1bz"), [Input::Menu]);
        assert_eq!(keys("\x1a"), [Input::Suspend]);
        assert_eq!(keys("\x1b\x1b").len(), 2);
        let mut decoder = Decoder::default();
        assert_eq!(decoder.feed("\x1b[200~one\rtw"), []);
        assert_eq!(decoder.idle(), [], "a paste is never released in parts");
        assert_eq!(
            decoder.feed("o\x03\x1d\x1b[201~"),
            [Input::Paste("one\ntwo\x03\x1d".into())],
            "what is pasted is never a key"
        );
    }

    #[test]
    fn several_lines_history_and_the_cursor() {
        let mut draft = Composer::default();
        draft.remember("first");
        draft.remember("second\nline");
        draft.remember("second\nline");
        draft.insert("mine");
        draft.up();
        assert_eq!(draft.text(), "second\nline");
        draft.up();
        assert_eq!(draft.text(), "second\nline", "to the line above first");
        draft.up();
        assert_eq!(draft.text(), "first");
        draft.down();
        draft.down();
        assert_eq!(draft.text(), "mine", "the person's own draft comes back");
        draft.clear();
        draft.insert("ab\ncd\u{1b}");
        assert_eq!(draft.text(), "ab\ncd");
        assert_eq!(
            draft.rows("> ", 40, 5, false),
            (vec!["> ab".into(), "  cd".into()], (1, 4))
        );
    }

    #[test]
    fn a_long_draft_wraps_and_shows_the_cursor_s_part() {
        let mut draft = Composer::default();
        draft.insert(&"日".repeat(40));
        let (rows, cursor) = draft.rows("> ", 20, 3, false);
        assert_eq!(rows.len(), 3);
        assert_eq!(cursor.0, 2);
        for row in &rows {
            assert!(crate::ui::ansi::width(row) < 20, "{row:?}");
        }
        let (hidden, _) = draft.rows("> ", 80, 3, true);
        assert_eq!(hidden, [format!("> {}", "*".repeat(40))]);
    }
}
