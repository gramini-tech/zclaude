//! The bar on the terminal's bottom row, and how it is drawn without disturbing
//! the child: inside a synchronized-output frame, then the cursor and drawing
//! attributes put back as the shadow screen has them (never with the terminal's
//! one save-cursor slot, which the child may be using itself).

use std::fmt::Write as _;

/// What the bar says: a few labelled segments, the first one highlighted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bar {
    pub segments: Vec<String>,
}

const STYLE: &str = "\x1b[0;48;2;22;21;28;38;2;200;200;208m";
const ACCENT: &str = "\x1b[1;38;2;124;138;255m";
const PLAIN: &str = "\x1b[22;38;2;200;200;208m";
const DIM: &str = "\x1b[38;2;107;107;120m";

impl Bar {
    /// The row's text for a terminal `width` wide, cut to fit; segments are split by a dim bar.
    #[must_use]
    pub fn line(&self, width: u16) -> String {
        let width = usize::from(width);
        let mut out = String::new();
        let mut used = 0;
        for (index, segment) in self.segments.iter().enumerate() {
            let separator = if index == 0 { " " } else { "  │  " };
            let room = width.saturating_sub(used);
            if room == 0 {
                break;
            }
            let piece: String = format!("{separator}{segment}").chars().take(room).collect();
            used += piece.chars().count();
            let colour = if index == 0 { ACCENT } else { PLAIN };
            let (sep, text) = piece.split_at(piece.len().min(separator.len()));
            let _ = write!(out, "{DIM}{sep}{colour}{text}");
        }
        let _ = write!(out, "{STYLE}{}", " ".repeat(width.saturating_sub(used)));
        out
    }

    /// Draw the bar on `row` (1-based) and put the cursor and attributes back.
    #[must_use]
    pub fn draw(&self, row: u16, width: u16, cursor: (u16, u16), attributes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[?2026h");
        out.extend_from_slice(format!("\x1b[{row};1H{STYLE}\x1b[2K").as_bytes());
        out.extend_from_slice(self.line(width).as_bytes());
        out.extend_from_slice(b"\x1b[0m");
        out.extend_from_slice(format!("\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1).as_bytes());
        out.extend_from_slice(attributes);
        out.extend_from_slice(b"\x1b[?2026l");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn fills_the_row_and_cuts_what_does_not_fit() {
        let bar = Bar {
            segments: vec!["● gramini".into(), "5h 23%".into(), "⌥Z menu".into()],
        };
        let wide = visible(&bar.line(60));
        assert_eq!(wide.chars().count(), 60);
        assert!(wide.starts_with(" ● gramini  │  5h 23%  │  ⌥Z menu"));
        let narrow = visible(&bar.line(14));
        assert_eq!(narrow.chars().count(), 14);
        assert!(narrow.starts_with(" ● gramini  │"));
    }

    #[test]
    fn draws_in_a_frame_and_puts_the_cursor_back_where_the_shadow_has_it() {
        let bar = Bar {
            segments: vec!["x".into()],
        };
        let drawn = String::from_utf8(bar.draw(24, 20, (4, 9), b"\x1b[1m")).unwrap();
        assert!(drawn.starts_with("\x1b[?2026h\x1b[24;1H"));
        assert!(drawn.ends_with("\x1b[0m\x1b[5;10H\x1b[1m\x1b[?2026l"));
        assert!(
            !drawn.contains("\x1b7") && !drawn.contains("\x1b8"),
            "never the terminal's save-cursor slot"
        );
    }
}
