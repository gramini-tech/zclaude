//! The keys a terminal sends, as Node's readline reads them: `Parser` turns
//! the bytes into the `Key`s `emitKeys` emits (arrow keys, Enter, Backspace,
//! control keys, plain characters), and `Line` is the line editor a prompt's
//! typed text lives in (readline's `kTtyWrite`), which is what a prompt's
//! key handler sees as `rl.line` and `rl.cursor`.

use std::time::Instant;

use super::ansi::{ESC, char_width, strip_vt};

/// What a key is, as readline names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Name {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Enter,
    Return,
    Tab,
    Backspace,
    Space,
    Escape,
    Clear,
    /// A letter, digit or other character; the name is the lowercase character.
    Char(char),
    /// A key readline names but nothing here handles (a function key, an unknown sequence).
    Other,
}

impl Name {
    #[must_use]
    pub fn is_char(self, c: char) -> bool {
        self == Self::Char(c)
    }

    /// `isEnterKey`: either newline character.
    #[must_use]
    pub fn is_enter(self) -> bool {
        matches!(self, Self::Enter | Self::Return)
    }

    #[must_use]
    pub fn is_number(self) -> bool {
        matches!(self, Self::Char(c) if c.is_ascii_digit())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub name: Name,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

impl Key {
    const fn new(name: Name) -> Self {
        Self {
            name,
            ctrl: false,
            meta: false,
            shift: false,
        }
    }

    #[must_use]
    pub fn plain(c: char) -> Self {
        Self::new(Name::Char(c))
    }
}

/// The keypress a typed character makes, for the prompts' tests.
#[cfg(test)]
#[must_use]
pub(crate) fn typed(c: char) -> Keypress {
    Keypress {
        sequence: Some(c.to_string()),
        key: Key::plain(c),
    }
}

/// A keypress with only a name, for the prompts' tests.
#[cfg(test)]
#[must_use]
pub(crate) fn named(name: Name) -> Keypress {
    Keypress {
        sequence: None,
        key: Key::new(name),
    }
}

/// One keypress as readline hands it on: the sequence typed (`None` for an
/// escape sequence) and what it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keypress {
    pub sequence: Option<String>,
    pub key: Key,
}

/// Bytes to keypresses, across reads: an escape sequence split over two reads
/// waits for the rest, and a lone escape becomes the escape key after 500 ms.
#[derive(Debug, Default)]
pub struct Parser {
    pending: String,
    escape_since: Option<Instant>,
}

const ESCAPE_CODE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

impl Parser {
    pub fn feed(&mut self, text: &str) -> Vec<Keypress> {
        let mut out = Vec::new();
        let text = format!("{}{text}", self.pending);
        self.pending.clear();
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match parse(chars.get(i..).unwrap_or_default()) {
                Parsed::Key(keypress, used) => {
                    i += used;
                    self.escape_since = None;
                    out.push(keypress);
                }
                Parsed::Incomplete => {
                    self.pending = chars.get(i..).unwrap_or_default().iter().collect();
                    if self.pending.chars().count() == 1 {
                        self.escape_since.get_or_insert(Instant::now());
                    }
                    break;
                }
            }
        }
        out
    }

    /// The escape key, when nothing followed a lone escape for 500 ms.
    pub fn escape_if_timed_out(&mut self) -> Option<Keypress> {
        if self.pending.chars().count() == 1
            && self
                .escape_since
                .is_some_and(|at| at.elapsed() >= ESCAPE_CODE_TIMEOUT)
        {
            self.pending.clear();
            self.escape_since = None;
            return Some(Keypress {
                sequence: Some(ESC.to_string()),
                key: Key::new(Name::Escape),
            });
        }
        None
    }

    /// When a lone escape should become the escape key, if one is pending.
    #[must_use]
    pub fn escape_deadline(&self) -> Option<Instant> {
        self.escape_since.map(|at| at + ESCAPE_CODE_TIMEOUT)
    }
}

enum Parsed {
    Key(Keypress, usize),
    Incomplete,
}

/// A reader over the characters of one key, as `emitKeys` yields them one at a time.
struct Reader<'a> {
    chars: &'a [char],
    at: usize,
}

impl Reader<'_> {
    fn next(&mut self) -> Option<char> {
        let c = self.chars.get(self.at).copied();
        if c.is_some() {
            self.at += 1;
        }
        c
    }
}

/// One key from the start of `chars` (Node's `emitKeys`); `Incomplete` when the
/// sequence needs characters that have not arrived.
fn parse(chars: &[char]) -> Parsed {
    let mut reader = Reader { chars, at: 0 };
    let Some(first) = reader.next() else {
        return Parsed::Incomplete;
    };
    let mut key = Key::new(Name::Other);
    let mut sequence = String::from(first);
    let mut ch = first;
    let mut escaped = false;
    if first == ESC {
        escaped = true;
        let Some(second) = reader.next() else {
            return Parsed::Incomplete;
        };
        sequence.push(second);
        ch = second;
        if ch == ESC {
            let Some(third) = reader.next() else {
                return Parsed::Incomplete;
            };
            sequence.push(third);
            ch = third;
        }
    }
    if escaped && (ch == 'O' || ch == '[') {
        let mut code = String::from(ch);
        let mut modifier = 0usize;
        macro_rules! read {
            () => {{
                let Some(c) = reader.next() else {
                    return Parsed::Incomplete;
                };
                sequence.push(c);
                c
            }};
        }
        if ch == 'O' {
            ch = read!();
            if ch.is_ascii_digit() {
                modifier = (ch.to_digit(10).unwrap_or(1) as usize).saturating_sub(1);
                ch = read!();
            }
            code.push(ch);
        } else {
            ch = read!();
            if ch == '[' {
                code.push('[');
                ch = read!();
            }
            // Buffer just enough for a complete sequence: "\x1b[24;5~" or "\x1b[1;5H". It
            // starts at the bracket: back over the character just read, which may be more
            // than one byte (a paste, or Alt-[ then a wide character).
            let cmd_start = sequence.len() - ch.len_utf8();
            if ch.is_ascii_digit() {
                ch = read!();
                if ch.is_ascii_digit() {
                    ch = read!();
                    if ch.is_ascii_digit() {
                        ch = read!();
                    }
                }
            }
            if ch == ';' {
                ch = read!();
                if ch.is_ascii_digit() {
                    let _ = read!();
                }
            }
            let cmd = sequence[cmd_start..].to_owned();
            if let Some((number, semi_modifier, terminator)) = tilde_form(&cmd) {
                code.push_str(&number);
                code.push(terminator);
                modifier = semi_modifier.map_or(0, |m| m.saturating_sub(1));
            } else if let Some((three, tilde)) = three_digit_form(&cmd) {
                let _ = tilde;
                code.push_str(&three);
            } else if let Some((m, letter)) = letter_form(&cmd) {
                code.push(letter);
                modifier = m.map_or(0, |m| m.saturating_sub(1));
            } else {
                code.push_str(&cmd);
            }
        }
        key.ctrl = modifier & 0x4 != 0;
        key.meta = modifier & 0xA != 0;
        key.shift = modifier & 0x1 != 0;
        key.name = csi_name(&code, &mut key);
        return Parsed::Key(
            Keypress {
                sequence: None,
                key,
            },
            reader.at,
        );
    }
    key.name = plain_name(ch, escaped, &mut key);
    let sequence = if escaped { None } else { Some(sequence) };
    Parsed::Key(Keypress { sequence, key }, reader.at)
}

/// What a bracket or `O` sequence is: the arrows, Home, End, Delete and the rest.
fn csi_name(code: &str, key: &mut Key) -> Name {
    match code {
        "[A" | "OA" => Name::Up,
        "[B" | "OB" => Name::Down,
        "[C" | "OC" => Name::Right,
        "[D" | "OD" => Name::Left,
        "[E" | "OE" => Name::Clear,
        "[F" | "OF" | "[4~" | "[8~" => Name::End,
        "[H" | "OH" | "[1~" | "[7~" => Name::Home,
        "[2~" => Name::Insert,
        "[3~" => Name::Delete,
        "[5~" => Name::PageUp,
        "[6~" => Name::PageDown,
        "[Z" => {
            key.shift = true;
            Name::Tab
        }
        "[a" => {
            key.shift = true;
            Name::Up
        }
        "[b" => {
            key.shift = true;
            Name::Down
        }
        _ => Name::Other,
    }
}

/// What an ordinary character is: Enter, Tab, Backspace, a control key or a letter.
fn plain_name(ch: char, escaped: bool, key: &mut Key) -> Name {
    match ch {
        '\r' => {
            key.meta = escaped;
            Name::Return
        }
        '\n' => {
            key.meta = escaped;
            Name::Enter
        }
        '\t' => {
            key.meta = escaped;
            Name::Tab
        }
        '\u{8}' | '\u{7f}' => {
            key.meta = escaped;
            Name::Backspace
        }
        ESC => {
            key.meta = escaped;
            Name::Escape
        }
        ' ' => {
            key.meta = escaped;
            Name::Space
        }
        c if !escaped && c <= '\u{1a}' => {
            key.ctrl = true;
            Name::Char((c as u8 + b'a' - 1) as char)
        }
        c if c.is_ascii_alphanumeric() => {
            key.shift = c.is_ascii_uppercase();
            key.meta = escaped;
            Name::Char(c.to_ascii_lowercase())
        }
        c if escaped => {
            key.meta = true;
            let _ = c;
            Name::Other
        }
        // A single unnamed character, such as "." or "é", is typed text.
        c => Name::Char(c),
    }
}

/// `/^(\d\d?)(?:;(\d))?([~^$])$/`: the number, the modifier, the terminator.
fn tilde_form(cmd: &str) -> Option<(String, Option<usize>, char)> {
    let terminator = cmd
        .chars()
        .last()
        .filter(|c| matches!(c, '~' | '^' | '$'))?;
    let body = &cmd[..cmd.len() - 1];
    let (number, modifier) = match body.split_once(';') {
        Some((n, m)) if m.len() == 1 && m.chars().all(|c| c.is_ascii_digit()) => {
            (n, m.parse::<usize>().ok())
        }
        Some(_) => return None,
        None => (body, None),
    };
    ((1..=2).contains(&number.len()) && number.chars().all(|c| c.is_ascii_digit()))
        .then(|| (number.to_owned(), modifier, terminator))
}

/// `/^(\d{3}~)$/`: the bracketed-paste codes.
fn three_digit_form(cmd: &str) -> Option<(String, char)> {
    (cmd.len() == 4 && cmd.ends_with('~') && cmd[..3].chars().all(|c| c.is_ascii_digit()))
        .then(|| (cmd.to_owned(), '~'))
}

/// `/^((\d;)?(\d))?([A-Za-z])$/`: the modifier and the letter.
fn letter_form(cmd: &str) -> Option<(Option<usize>, char)> {
    let letter = cmd.chars().last().filter(char::is_ascii_alphabetic)?;
    let body = &cmd[..cmd.len() - 1];
    let modifier = match body.len() {
        0 => None,
        1 if body.chars().all(|c| c.is_ascii_digit()) => body.parse().ok(),
        3 if body.as_bytes().get(1) == Some(&b';')
            && body.chars().next().is_some_and(|c| c.is_ascii_digit())
            && body.chars().nth(2).is_some_and(|c| c.is_ascii_digit()) =>
        {
            body[2..].parse().ok()
        }
        _ => return None,
    };
    Some((modifier, letter))
}

/// What the editor did with a key besides editing the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// Enter: the line was submitted (and is now empty).
    Submitted,
    /// Ctrl-C.
    Interrupt,
    /// Ctrl-D on an empty line: the input is closed.
    Eof,
}

/// The line a prompt's typing goes into, as readline keeps it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    /// The typed text.
    pub line: String,
    /// The cursor's place in it, in characters.
    pub cursor: usize,
    /// The prompt shown before it; the prompt's frame sets it.
    pub prompt: String,
    /// The output's columns; `None` when the terminal reports none (no wrapping).
    pub columns: Option<usize>,
    /// When the previous key was Return, for the crlf delay.
    saw_return_at: Option<Instant>,
}

/// readline's tab size.
const TAB_SIZE: usize = 8;
const CRLF_DELAY: std::time::Duration = std::time::Duration::from_millis(100);
const LINE_ENDINGS: [char; 4] = ['\r', '\n', '\u{2028}', '\u{2029}'];

impl Line {
    /// The text before the cursor.
    #[must_use]
    pub fn before_cursor(&self) -> &str {
        let end = self.char_index(self.cursor);
        &self.line[..end]
    }

    fn char_index(&self, cursor: usize) -> usize {
        self.line
            .char_indices()
            .nth(cursor)
            .map_or(self.line.len(), |(i, _)| i)
    }

    /// The cursor's place on the screen (readline `getCursorPos`).
    #[must_use]
    pub fn cursor_pos(&self) -> (usize, usize) {
        let before = self.before_cursor();
        let mut offset = 0usize;
        for c in strip_vt(&format!("{}{before}", self.prompt)).chars() {
            if c == '\n' {
                continue;
            }
            // A tab runs to the next multiple of the tab size.
            if c == '\t' {
                offset += TAB_SIZE - (offset % TAB_SIZE);
                continue;
            }
            let w = char_width(c);
            if w > 1
                && let Some(col) = self.columns.filter(|c| *c > 0)
                && (offset + 1).is_multiple_of(col)
            {
                offset += 1;
            }
            offset += w;
        }
        match self.columns.filter(|c| *c > 0) {
            Some(col) => {
                let cols = offset % col;
                (cols, (offset - cols) / col)
            }
            None => (offset, 0),
        }
    }

    /// Where the prompt ends and the typing begins on the prompt line.
    pub fn set_prompt(&mut self, prompt: &str) {
        prompt.clone_into(&mut self.prompt);
    }

    /// Clear the line (readline `clearLine`).
    pub fn clear(&mut self) {
        self.line.clear();
        self.cursor = 0;
    }

    /// Type `text` into the line as if pasted (readline `write`).
    pub fn insert(&mut self, text: &str) -> Option<Signal> {
        let mut rest = text;
        let mut submitted = false;
        while let Some(at) = rest.find(LINE_ENDINGS) {
            let (part, tail) = rest.split_at(at);
            self.insert_string(part);
            self.submit();
            submitted = true;
            let tail = tail.strip_prefix("\r\n").unwrap_or(&tail[1..]);
            rest = tail;
        }
        self.insert_string(rest);
        submitted.then_some(Signal::Submitted)
    }

    fn insert_string(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let at = self.char_index(self.cursor);
        self.line.insert_str(at, text);
        self.cursor += text.chars().count();
    }

    fn submit(&mut self) {
        self.line.clear();
        self.cursor = 0;
    }

    fn delete_left(&mut self) {
        if self.cursor > 0 {
            let end = self.char_index(self.cursor);
            let start = self.char_index(self.cursor - 1);
            self.line.replace_range(start..end, "");
            self.cursor -= 1;
        }
    }

    fn delete_right(&mut self) {
        if self.cursor < self.line.chars().count() {
            let start = self.char_index(self.cursor);
            let end = self.char_index(self.cursor + 1);
            self.line.replace_range(start..end, "");
        }
    }

    fn move_cursor(&mut self, dx: isize) {
        if dx == 0 {
            return;
        }
        let step = dx.unsigned_abs();
        self.cursor = if dx < 0 {
            self.cursor.saturating_sub(step)
        } else {
            self.cursor
                .saturating_add(step)
                .min(self.line.chars().count())
        };
    }

    fn delete_line_left(&mut self) {
        let end = self.char_index(self.cursor);
        self.line.replace_range(..end, "");
        self.cursor = 0;
    }

    fn delete_line_right(&mut self) {
        let at = self.char_index(self.cursor);
        self.line.truncate(at);
    }

    fn delete_word_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let before: Vec<char> = self.before_cursor().chars().collect();
        let keep = before.len() - word_back(&before);
        self.line = format!(
            "{}{}",
            before.iter().take(keep).collect::<String>(),
            self.line
                .get(self.char_index(self.cursor)..)
                .unwrap_or_default()
        );
        self.cursor = keep;
    }

    fn delete_word_right(&mut self) {
        let at = self.char_index(self.cursor);
        let after: Vec<char> = self.line.get(at..).unwrap_or_default().chars().collect();
        let n = word_forward(&after);
        self.line = format!(
            "{}{}",
            self.line.get(..at).unwrap_or_default(),
            after.iter().skip(n).collect::<String>()
        );
    }

    fn word_left(&mut self) {
        let before: Vec<char> = self.before_cursor().chars().collect();
        let n = word_back(&before);
        self.cursor -= n;
    }

    fn word_right(&mut self) {
        let at = self.char_index(self.cursor);
        let after: Vec<char> = self.line[at..].chars().collect();
        let n = word_forward(&after);
        self.cursor += n;
    }

    /// Apply a key (readline `kTtyWrite`): the line and cursor change, and a
    /// submitted line, Ctrl-C or an EOF on an empty line is reported.
    pub fn write(&mut self, keypress: &Keypress, now: Instant) -> Option<Signal> {
        let key = keypress.key;
        if key.name == Name::Escape {
            return None;
        }
        if key.ctrl && key.shift {
            match key.name {
                Name::Backspace => self.delete_line_left(),
                Name::Delete => self.delete_line_right(),
                _ => {}
            }
        } else if key.ctrl {
            match key.name {
                Name::Char('c') => return Some(Signal::Interrupt),
                Name::Char('h') => self.delete_left(),
                Name::Char('d') => {
                    let len = self.line.chars().count();
                    if self.cursor == 0 && len == 0 {
                        return Some(Signal::Eof);
                    }
                    if self.cursor < len {
                        self.delete_right();
                    }
                }
                Name::Char('u') => self.delete_line_left(),
                Name::Char('k') => self.delete_line_right(),
                Name::Char('a') => self.move_cursor(isize::MIN),
                Name::Char('e') => self.move_cursor(isize::MAX),
                Name::Char('b') => self.move_cursor(-1),
                Name::Char('f') => self.move_cursor(1),
                Name::Char('w') | Name::Backspace => self.delete_word_left(),
                Name::Delete => self.delete_word_right(),
                Name::Left => self.word_left(),
                Name::Right => self.word_right(),
                _ => {}
            }
        } else if key.meta {
            match key.name {
                Name::Char('b') => self.word_left(),
                Name::Char('f') => self.word_right(),
                Name::Char('d') | Name::Delete => self.delete_word_right(),
                Name::Backspace => self.delete_word_left(),
                _ => {}
            }
        } else {
            match key.name {
                Name::Return => {
                    self.saw_return_at = Some(now);
                    self.submit();
                    return Some(Signal::Submitted);
                }
                Name::Enter => {
                    let stale = self
                        .saw_return_at
                        .is_none_or(|at| now.duration_since(at) > CRLF_DELAY);
                    self.saw_return_at = None;
                    if stale {
                        self.submit();
                        return Some(Signal::Submitted);
                    }
                }
                Name::Backspace => self.delete_left(),
                Name::Delete => self.delete_right(),
                Name::Left => self.move_cursor(-1),
                Name::Right => self.move_cursor(1),
                Name::Home => self.move_cursor(isize::MIN),
                Name::End => self.move_cursor(isize::MAX),
                // Up and down walk a history this editor does not keep.
                Name::Up | Name::Down => {}
                // Tab completes nothing here, so it is typed like any character.
                Name::Tab => return self.insert("\t"),
                _ => {
                    if let Some(sequence) = &keypress.sequence
                        && !sequence.is_empty()
                    {
                        return self.insert(sequence);
                    }
                }
            }
        }
        None
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `/^\s*(?:[^\w\s]+|\w+)?/` over the reversed text before the cursor: how many characters the word back spans.
fn word_back(before: &[char]) -> usize {
    let mut rest = before;
    while let Some((last, head)) = rest.split_last() {
        if !last.is_whitespace() {
            break;
        }
        rest = head;
    }
    let word = rest.last().copied().is_some_and(is_word);
    while let Some((last, head)) = rest.split_last() {
        if last.is_whitespace() || is_word(*last) != word {
            break;
        }
        rest = head;
    }
    before.len() - rest.len()
}

/// `/^(?:\s+|\W+|\w+)\s*/` over the text after the cursor: how many characters the word forward spans.
fn word_forward(after: &[char]) -> usize {
    let first = after.first().copied();
    let mut taken = 0;
    for (n, c) in after.iter().enumerate() {
        let same = match first {
            Some(f) if f.is_whitespace() => c.is_whitespace(),
            Some(f) if is_word(f) => is_word(*c),
            _ => !is_word(*c) && !c.is_whitespace(),
        };
        if !same {
            break;
        }
        taken = n + 1;
    }
    let trailing = after
        .iter()
        .skip(taken)
        .take_while(|c| c.is_whitespace())
        .count();
    taken + trailing
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<Keypress> {
        Parser::default().feed(text)
    }

    #[test]
    fn arrows_enter_backspace_and_control_keys_are_named_as_readline_names_them() {
        let names: Vec<Name> = keys("\x1b[A\x1b[B\r\x7f\x03aB5")
            .iter()
            .map(|k| k.key.name)
            .collect();
        assert_eq!(
            names,
            [
                Name::Up,
                Name::Down,
                Name::Return,
                Name::Backspace,
                Name::Char('c'),
                Name::Char('a'),
                Name::Char('b'),
                Name::Char('5')
            ]
        );
        assert!(keys("\x03")[0].key.ctrl);
        assert!(keys("B")[0].key.shift);
        assert!(
            keys("\x1b[3~")[0].sequence.is_none(),
            "an escape sequence is not typed"
        );
        assert_eq!(keys("a")[0].sequence.as_deref(), Some("a"));
    }

    #[test]
    fn a_split_escape_sequence_waits_and_a_lone_escape_times_out() {
        let mut parser = Parser::default();
        assert_eq!(parser.feed("\x1b["), []);
        let got = parser.feed("A");
        assert_eq!(got[0].key.name, Name::Up);
        assert_eq!(parser.feed("\x1b"), []);
        assert!(parser.escape_deadline().is_some());
        assert_eq!(
            parser.escape_if_timed_out().map(|k| k.key.name),
            None,
            "too soon"
        );
        std::thread::sleep(ESCAPE_CODE_TIMEOUT + std::time::Duration::from_millis(20));
        assert_eq!(
            parser.escape_if_timed_out().map(|k| k.key.name),
            Some(Name::Escape)
        );
    }

    #[test]
    fn typing_moves_the_cursor_and_edits_like_readline() {
        let now = Instant::now();
        let mut line = Line::default();
        for keypress in keys("work") {
            assert_eq!(line.write(&keypress, now), None);
        }
        assert_eq!((line.line.as_str(), line.cursor), ("work", 4));
        line.write(&keys("\x1b[D")[0], now);
        line.write(&keys("\x1b[D")[0], now);
        line.write(&keys("\x7f")[0], now);
        assert_eq!((line.line.as_str(), line.cursor), ("wrk", 1));
        line.write(&keys("\x1b[C")[0], now);
        line.write(&keys("\x15")[0], now);
        assert_eq!((line.line.as_str(), line.cursor), ("k", 0));
        line.write(&keys("\r")[0], now);
        assert_eq!((line.line.as_str(), line.cursor), ("", 0));
    }

    #[test]
    fn control_c_and_an_empty_control_d_signal() {
        let now = Instant::now();
        let mut line = Line::default();
        assert_eq!(line.write(&keys("\x03")[0], now), Some(Signal::Interrupt));
        assert_eq!(line.write(&keys("\x04")[0], now), Some(Signal::Eof));
        line.write(&keys("xy")[0], now);
        line.write(&keys("y")[0], now);
        line.write(&keys("\x1b[D")[0], now);
        assert_eq!(
            line.write(&keys("\x04")[0], now),
            None,
            "delete, not EOF, on a line with text"
        );
        assert_eq!(line.line, "x");
    }

    #[test]
    fn enter_reports_the_submission_and_a_following_newline_is_swallowed() {
        let now = Instant::now();
        let mut line = Line::default();
        line.write(&keys("ab")[0], now);
        line.write(&keys("b")[0], now);
        assert_eq!(line.write(&keys("\r")[0], now), Some(Signal::Submitted));
        assert_eq!(line.write(&keys("\n")[0], now), None, "crlf delay");
        line.write(&keys("\t")[0], now);
        assert_eq!(line.line, "\t", "a tab is typed when nothing completes");
    }

    #[test]
    fn the_cursor_position_counts_the_prompt_and_the_line() {
        let mut line = Line::default();
        line.set_prompt("? Name: (work) ");
        line.insert("ab");
        line.move_cursor(-1);
        assert_eq!(line.cursor_pos(), (16, 0));
        line.columns = Some(10);
        assert_eq!(line.cursor_pos(), (6, 1));
    }

    #[test]
    fn words_are_deleted_and_crossed_by_the_same_rules() {
        let now = Instant::now();
        let mut line = Line::default();
        line.insert("one two-three ");
        line.write(&keys("\x17")[0], now);
        assert_eq!(line.line, "one two-", "a word and the space after it go");
        line.write(&keys("\x1bb")[0], now);
        line.write(&keys("\x1bb")[0], now);
        assert_eq!(line.cursor, 4, "punctuation is a word of its own");
        line.write(&keys("\x1bd")[0], now);
        assert_eq!(line.line, "one -");
    }
}

#[cfg(test)]
mod wide_tests {
    use super::*;

    /// `ESC [` followed by a character of more than one byte (Alt-[ then é, or a paste
    /// carrying it): no panic, in any prompt.
    #[test]
    fn an_escape_bracket_and_a_wide_character_do_not_panic() {
        let r = std::panic::catch_unwind(|| Parser::default().feed("\u{1b}[é"));
        assert!(r.is_ok(), "Parser::feed panicked");
        let r = std::panic::catch_unwind(|| Parser::default().feed("a\u{1b}[Ωz"));
        assert!(r.is_ok());
    }
}
