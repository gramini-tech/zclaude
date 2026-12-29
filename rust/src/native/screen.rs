//! The screen of a program that draws one, as text, and the keys that are typed to it by name.

use std::num::NonZeroU16;

use vt100::{Callbacks, Color, Parser, Screen};

pub const ROWS: u16 = 40;
pub const COLS: u16 = 120;
/// A screen with more lines than this in another colour is painted, and none of them stands out.
const MARKED: usize = 8;

/// The named keys, as a terminal sends them.
const KEYS: [(&str, &str); 29] = [
    ("enter", "\r"),
    ("esc", "\x1b"),
    ("tab", "\t"),
    ("s-tab", "\x1b[Z"),
    ("space", " "),
    ("lt", "<"),
    ("bs", "\x7f"),
    ("del", "\x1b[3~"),
    ("up", "\x1b[A"),
    ("down", "\x1b[B"),
    ("right", "\x1b[C"),
    ("left", "\x1b[D"),
    ("home", "\x1b[H"),
    ("end", "\x1b[F"),
    ("insert", "\x1b[2~"),
    ("pgup", "\x1b[5~"),
    ("pgdn", "\x1b[6~"),
    ("f1", "\x1bOP"),
    ("f2", "\x1bOQ"),
    ("f3", "\x1bOR"),
    ("f4", "\x1bOS"),
    ("f5", "\x1b[15~"),
    ("f6", "\x1b[17~"),
    ("f7", "\x1b[18~"),
    ("f8", "\x1b[19~"),
    ("f9", "\x1b[20~"),
    ("f10", "\x1b[21~"),
    ("f11", "\x1b[23~"),
    ("f12", "\x1b[24~"),
];
/// The ones that a program may want in another form.
const MOVES: [&str; 6] = ["up", "down", "right", "left", "home", "end"];

/// An empty terminal of the size that programs get.
pub fn blank<C: Callbacks>(callbacks: C) -> Parser<C> {
    let size = |n| NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN);
    Parser::new_with_callbacks(size(ROWS), size(COLS), 0, callbacks)
}

/// A piece of what is typed.
#[derive(Debug, PartialEq)]
enum Stroke<'a> {
    Words(&'a str),
    Named(&'static str, &'static str),
    /// With the control key held.
    Control(u8),
}

fn named(name: &str) -> Option<Stroke<'static>> {
    let name = name.to_ascii_lowercase();
    if let Some(letter) = name.strip_prefix("c-") {
        let byte = letter.bytes().next().filter(|_| letter.len() == 1)?;
        return Some(Stroke::Control(byte.to_ascii_uppercase() & 0x1f));
    }
    let found = KEYS.iter().find(|(known, _)| *known == name);
    found.map(|(name, sent)| Stroke::Named(name, sent))
}

/// Text with `<enter>` and its like in it, taken apart. What is no key's name is text.
fn strokes(keys: &str) -> Vec<Stroke<'_>> {
    let mut out = Vec::new();
    let mut rest = keys;
    let mut from = 0;
    while let Some(at) = rest.get(from..).and_then(|part| part.find('<')) {
        let at = from + at;
        let (before, after) = rest.split_at(at);
        let key = after.find('>').and_then(|end| {
            let key = named(after.get(1..end)?)?;
            Some((key, after.get(end + 1..)?))
        });
        match key {
            Some((key, behind)) => {
                out.push(Stroke::Words(before));
                out.push(key);
                (rest, from) = (behind, 0);
            }
            None => from = at + 1,
        }
    }
    out.push(Stroke::Words(rest));
    out.retain(|stroke| *stroke != Stroke::Words(""));
    out
}

/// What a terminal sends for these keys. `drawn` is what the program has drawn so far: it may have
/// asked for the arrows in another form.
#[must_use]
pub fn typed(keys: &str, drawn: &[u8]) -> Vec<u8> {
    let mut terminal = blank(());
    terminal.process(drawn);
    let is_other = terminal.screen().application_cursor();
    let of = |stroke: Stroke<'_>| match stroke {
        Stroke::Words(words) => words.replace("\r\n", "\r").replace('\n', "\r").into_bytes(),
        Stroke::Named(name, sent) if is_other && MOVES.contains(&name) => {
            sent.replace('[', "O").into_bytes()
        }
        Stroke::Named(_, sent) => sent.as_bytes().to_vec(),
        Stroke::Control(byte) => vec![byte],
    };
    strokes(keys).into_iter().flat_map(of).collect()
}

/// The lines of text among these keys: to a program that takes commands, each is one.
#[must_use]
pub fn lines(keys: &str) -> Vec<String> {
    let of = |stroke: Stroke<'_>| match stroke {
        Stroke::Words(words) => words.to_owned(),
        Stroke::Named("enter", _) => "\n".to_owned(),
        Stroke::Named("space" | "lt", sent) => sent.to_owned(),
        Stroke::Named(..) | Stroke::Control(_) => String::new(),
    };
    let whole: String = strokes(keys).into_iter().map(of).collect();
    // One letter is a key, as in an editor or a menu.
    let lines = whole
        .lines()
        .map(str::trim)
        .filter(|line| line.chars().count() > 1);
    lines.map(str::to_owned).collect()
}

/// The screen after all of this was drawn: its text, where the cursor is and what stands out.
#[must_use]
pub fn shown(drawn: &[u8]) -> String {
    let mut terminal = blank(());
    terminal.process(drawn);
    let screen = terminal.screen();
    let rows = screen.rows(0, COLS).map(|row| row.trim_end().to_owned());
    let rows: Vec<String> = rows.collect();
    let text = rows.join("\n");
    let (row, col) = screen.cursor_position();
    let cursor = if screen.hide_cursor() {
        String::new()
    } else {
        format!("\n[cursor: line {}, column {}]", row + 1, col + 1)
    };
    let marked: Vec<String> = (0..ROWS).filter_map(|row| marked(screen, row)).collect();
    let stands_out = if marked.is_empty() || marked.len() > MARKED {
        String::new()
    } else {
        format!("\n[highlighted: {}]", marked.join(" | "))
    };
    format!("{}{cursor}{stands_out}", text.trim_end())
}

/// What of a line stands on another background.
fn marked(screen: &Screen, row: u16) -> Option<String> {
    let cells = (0..COLS).filter_map(|col| screen.cell(row, col));
    let marked = cells.filter(|cell| cell.inverse() || cell.bgcolor() != Color::Default);
    let text: String = marked.map(vt100::Cell::contents).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_words_and_names_and_what_is_neither_is_typed_as_it_stands() {
        assert_eq!(typed("ihello<esc>:wq<Enter>", b""), b"ihello\x1b:wq\r");
        assert_eq!(typed("a <b> < c<lt>enter>", b""), b"a <b> < c<enter>");
        assert_eq!(typed("<c-c><c-X>\n", b""), b"\x03\x18\r");
        assert_eq!(typed("<up><f1>", b""), b"\x1b[A\x1bOP");
        assert_eq!(
            typed("<up><f1>", b"\x1b[?1h"),
            b"\x1bOA\x1bOP",
            "as asked for"
        );
    }

    #[test]
    fn the_lines_that_are_typed_can_be_judged_and_single_keys_are_none() {
        assert_eq!(lines("rm -rf x<enter>ls<space>-l"), ["rm -rf x", "ls -l"]);
        assert_eq!(lines("<esc>q<down>").len(), 0);
    }

    #[test]
    fn a_screen_is_told_as_text_with_the_cursor_and_what_stands_out() {
        let drawn = "\x1b[2J\x1b[Hone\r\n\x1b[7m two \x1b[0m\r\nthree\x1b[1;2H";
        let said = shown(drawn.as_bytes());
        assert_eq!(
            said,
            "one\n two\nthree\n[cursor: line 1, column 2]\n[highlighted: two]"
        );
        assert_eq!(shown(b"\x1b[?25lx"), "x");
    }
}
