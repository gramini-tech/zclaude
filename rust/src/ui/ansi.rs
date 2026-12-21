//! The terminal codes and the text measures the prompts draw with: the
//! sequences Node's @inquirer/ansi writes, `stripVTControlCharacters`, the
//! width of a string as `getStringWidth` counts it, and the hard wrap
//! `wrapAnsi` applies with word wrapping off.

use std::fmt::Write as _;

pub const ESC: char = '\u{1b}';
/// Move the cursor to the first column.
pub const CURSOR_LEFT: &str = "\u{1b}[G";
/// Hide the cursor.
pub const CURSOR_HIDE: &str = "\u{1b}[?25l";
/// Show the cursor.
pub const CURSOR_SHOW: &str = "\u{1b}[?25h";
const ERASE_LINE: &str = "\u{1b}[2K";

/// Move the cursor up by `rows` (nothing when `rows` is 0).
#[must_use]
pub fn cursor_up(rows: usize) -> String {
    if rows > 0 {
        format!("{ESC}[{rows}A")
    } else {
        String::new()
    }
}

/// Move the cursor down by `rows` (nothing when `rows` is 0).
#[must_use]
pub fn cursor_down(rows: usize) -> String {
    if rows > 0 {
        format!("{ESC}[{rows}B")
    } else {
        String::new()
    }
}

/// Move the cursor to column `col` (0 is the first column).
#[must_use]
pub fn cursor_to(col: usize) -> String {
    format!("{ESC}[{}G", col + 1)
}

/// Erase `lines` lines ending at the one the cursor is on, and return to column 0.
#[must_use]
pub fn erase_lines(lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    let mut out = String::new();
    for _ in 1..lines {
        let _ = write!(out, "{ERASE_LINE}{}", cursor_up(1));
    }
    let _ = write!(out, "{ERASE_LINE}{CURSOR_LEFT}");
    out
}

/// The text without its terminal escape sequences (Node's `stripVTControlCharacters`):
/// CSI sequences, OSC until BEL or ST, and a two-character escape.
#[must_use]
pub fn strip_vt(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ESC {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // Parameters and intermediates, then the final byte.
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                let mut last = '\0';
                for n in chars.by_ref() {
                    if n == '\u{7}' || (last == ESC && n == '\\') {
                        break;
                    }
                    last = n;
                }
            }
            Some(_) | None => {}
        }
    }
    out
}

/// How many cells a character takes (Node's `getStringWidth`, to the ranges a
/// prompt meets): 2 for the East Asian wide and fullwidth characters, 0 for
/// combining marks, zero-width characters and controls, else 1.
#[must_use]
pub fn char_width(c: char) -> usize {
    let cp = c as u32;
    let wide = matches!(cp,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1B000..=0x1B001
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F200..=0x1F320
            | 0x1F32D..=0x1F335
            | 0x1F337..=0x1F37C
            | 0x1F37E..=0x1F393
            | 0x1F3A0..=0x1F3CA
            | 0x1F3CF..=0x1F3D3
            | 0x1F3E0..=0x1F3F0
            | 0x1F3F4
            | 0x1F3F8..=0x1F43E
            | 0x1F440
            | 0x1F442..=0x1F4FC
            | 0x1F4FF..=0x1F53D
            | 0x1F54B..=0x1F54E
            | 0x1F550..=0x1F567
            | 0x1F57A
            | 0x1F595..=0x1F596
            | 0x1F5A4
            | 0x1F5FB..=0x1F64F
            | 0x1F680..=0x1F6C5
            | 0x1F6CC
            | 0x1F6D0..=0x1F6D2
            | 0x1F6D5..=0x1F6D7
            | 0x1F6EB..=0x1F6EC
            | 0x1F6F4..=0x1F6FC
            | 0x1F7E0..=0x1F7EB
            | 0x1F90C..=0x1F93A
            | 0x1F93C..=0x1F945
            | 0x1F947..=0x1F978
            | 0x1F97A..=0x1F9CB
            | 0x1F9CD..=0x1F9FF
            | 0x1FA70..=0x1FA74
            | 0x1FA78..=0x1FA7A
            | 0x1FA80..=0x1FA86
            | 0x1FA90..=0x1FAA8
            | 0x1FAB0..=0x1FAB6
            | 0x1FAC0..=0x1FAC2
            | 0x1FAD0..=0x1FAD6
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD);
    if wide {
        return 2;
    }
    // Combining marks, variation selectors, zero-width characters and control characters.
    let zero = matches!(cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x20D0..=0x20F0
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF);
    if zero || c.is_control() {
        return 0;
    }
    1
}

/// The width of a text in cells, escape sequences not counted.
#[must_use]
pub fn width(text: &str) -> usize {
    strip_vt(text).chars().map(char_width).sum()
}

/// The text cut into rows of at most `columns` cells (Node's `wrapAnsi` with
/// `wordWrap: false`, `trim: false`): words are split at spaces, a word too
/// long for what is left of the row starts the next row and is broken wherever
/// it must be, escape sequences take no room, and a colour open at a row's end
/// is closed there and reopened on the next row.
#[must_use]
pub fn hard_wrap(line: &str, columns: usize) -> Vec<String> {
    let normalized: String = unicode_normalization::UnicodeNormalization::nfc(line).collect();
    let line = normalized.as_str();
    let mut rows = vec![String::new()];
    let mut row_length = 0usize;
    for (index, word) in line.split(' ').enumerate() {
        if index != 0 {
            if row_length >= columns {
                rows.push(String::new());
                row_length = 0;
            }
            // With trimming off the space is kept wherever it falls.
            rows.last_mut().unwrap_or(&mut String::new()).push(' ');
            row_length += 1;
        }
        let word_length = width(word);
        if row_length + word_length > columns && row_length > 0 && word_length > 0 {
            if row_length < columns {
                wrap_word(&mut rows, word, columns);
                row_length = rows.last().map_or(0, |r| width(r));
                continue;
            }
            rows.push(String::new());
            row_length = 0;
        }
        if row_length + word_length > columns && word_length > 0 {
            wrap_word(&mut rows, word, columns);
            row_length = rows.last().map_or(0, |r| width(r));
            continue;
        }
        rows.last_mut().unwrap_or(&mut String::new()).push_str(word);
        row_length += word_length;
    }
    let joined = rows.join("\n");
    let mut out = Vec::new();
    for row in joined.split('\n') {
        out.push(row.to_owned());
    }
    reopen_codes(&out)
}

/// One word into rows, a cluster at a time, broken wherever the row is full
/// (fast-wrap-ansi's `wrapWord`): an escape sequence is carried but takes no
/// room once it has begun, and the character after its escape is placed by
/// its own width like any other.
fn wrap_word(rows: &mut Vec<String>, word: &str, columns: usize) {
    let mut visible = rows.last().map_or(0, |r| width(r));
    let clusters = clusters(word);
    let mut inside_escape = false;
    for (n, cluster) in clusters.iter().enumerate() {
        let len = width(cluster);
        if visible + len <= columns {
            rows.last_mut()
                .unwrap_or(&mut String::new())
                .push_str(cluster);
        } else {
            rows.push((*cluster).to_owned());
            visible = 0;
        }
        if *cluster == "\u{1b}" {
            inside_escape = true;
        }
        if inside_escape {
            if cluster.starts_with('m') {
                inside_escape = false;
            }
        } else {
            visible += len;
            if visible == columns && n + 1 < clusters.len() {
                rows.push(String::new());
                visible = 0;
            }
        }
    }
    // A last row that shows nothing (escape codes only) belongs to the row before it.
    if visible == 0 && rows.len() > 1 && rows.last().is_some_and(|r| !r.is_empty()) {
        let last = rows.pop().unwrap_or_default();
        if let Some(before) = rows.last_mut() {
            before.push_str(&last);
        }
    }
}

/// The text as grapheme clusters: a character and the marks that follow it
/// (Intl.Segmenter, to the extent a prompt needs it).
fn clusters(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let joins_next = chars
            .peek()
            .is_some_and(|(_, next)| char_width(*next) == 0 && !next.is_ascii());
        if joins_next {
            continue;
        }
        out.push(&text[start..i + c.len_utf8()]);
        start = i + c.len_utf8();
    }
    out
}

/// fast-wrap-ansi's last pass: the colour open at a row's end is closed there
/// and reopened on the next row.
fn reopen_codes(rows: &[String]) -> Vec<String> {
    let mut open: Option<u32> = None;
    let mut out: Vec<String> = Vec::with_capacity(rows.len());
    for (n, row) in rows.iter().enumerate() {
        let mut text = String::new();
        if n > 0
            && let Some(code) = open.filter(|c| closing_code(*c).is_some())
        {
            let _ = write!(text, "{ESC}[{code}m");
        }
        text.push_str(row);
        // The last colour code in the row is the one open after it.
        let mut rest: &str = row;
        while let Some(at) = rest.find(ESC) {
            let after = &rest[at + 1..];
            if let Some(code) = after
                .strip_prefix('[')
                .and_then(|p| p.split_once('m'))
                .and_then(|(digits, _)| digits.parse::<u32>().ok())
            {
                open = (code != 39).then_some(code);
            }
            rest = after;
        }
        if n + 1 < rows.len()
            && let Some(close) = open.and_then(closing_code)
        {
            let _ = write!(text, "{ESC}[{close}m");
        }
        out.push(text);
    }
    out
}

fn closing_code(open: u32) -> Option<u32> {
    match open {
        30..=37 | 90..=97 => Some(39),
        40..=47 | 100..=107 => Some(49),
        1 | 2 => Some(22),
        3 => Some(23),
        4 => Some(24),
        _ => None,
    }
}

/// A count as a signed number, for arithmetic that may go below zero.
#[must_use]
pub fn signed(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

/// A signed number as a count; below zero is none.
#[must_use]
pub fn unsigned(n: isize) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// JavaScript's `String.prototype.trimEnd`.
#[must_use]
pub fn trim_end(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erasing_lines_clears_each_and_climbs() {
        assert_eq!(erase_lines(0), "");
        assert_eq!(erase_lines(1), "\u{1b}[2K\u{1b}[G");
        assert_eq!(erase_lines(2), "\u{1b}[2K\u{1b}[1A\u{1b}[2K\u{1b}[G");
    }

    #[test]
    fn measures_skip_the_codes_and_count_wide_characters_twice() {
        assert_eq!(strip_vt("\u{1b}[36m❯ claude\u{1b}[39m"), "❯ claude");
        assert_eq!(width("\u{1b}[36m❯ claude\u{1b}[39m"), 8);
        assert_eq!(width("日本"), 4);
        assert_eq!(width("e\u{301}"), 1);
    }

    #[test]
    fn a_long_line_breaks_as_fast_wrap_ansi_breaks_it() {
        // Each case is what Node's wrapAnsi answers with trim and wordWrap off (see tmp/ui-lane/wrap2.mjs).
        let cases: [(&str, usize, &[&str]); 7] = [
            (
                "\u{1b}[1mabcde\u{1b}[22m fghi",
                5,
                &["\u{1b}[1mabcde\u{1b}[22m", " fghi"],
            ),
            ("日本語", 5, &["日本", "語"]),
            (
                "ab\u{1b}[36m日本\u{1b}[39mcd",
                6,
                &["ab\u{1b}[36m日本\u{1b}[39m", "\u{1b}[36m\u{1b}[39mcd"],
            ),
            ("one two", 3, &["one", " tw", "o"]),
            ("short", 80, &["short"]),
            (
                "\u{1b}[36m❯ a long profile name that does not fit\u{1b}[39m",
                12,
                &[
                    "\u{1b}[36m❯ a long pro\u{1b}[39m",
                    "\u{1b}[36mfile name th\u{1b}[39m",
                    "\u{1b}[36mat does not \u{1b}[39m",
                    "\u{1b}[36mfit\u{1b}[39m",
                ],
            ),
            ("a  b   c", 4, &["a  b", "   c"]),
        ];
        for (text, columns, rows) in cases {
            assert_eq!(hard_wrap(text, columns), rows, "{text:?} at {columns}");
        }
    }
}
