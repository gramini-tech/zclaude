//! The bar on the terminal's bottom row, and how it is drawn without disturbing
//! the child: inside a synchronized-output frame, then the cursor and drawing
//! attributes put back as the shadow screen has them (never with the terminal's
//! one save-cursor slot, which the child may be using itself).

use std::fmt::Write as _;

use crate::ui::ansi::char_width;
use crate::ui::terminal::Colour;

/// What the bar says: a few labelled segments, the first one highlighted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bar {
    pub segments: Vec<String>,
}

/// The bar's colours: the row's own, then the accent, plain and dim text on it.
struct Styles {
    base: String,
    accent: String,
    plain: String,
    dim: String,
}

const BACKGROUND: [u8; 3] = [22, 21, 28];
const TEXT: [u8; 3] = [200, 200, 208];
const ACCENT: [u8; 3] = [124, 138, 255];
const DIM: [u8; 3] = [107, 107, 120];

impl Styles {
    /// The terminal's own colour, or reverse video when it takes none (`NO_COLOR`,
    /// `TERM=dumb`): a bar must stand apart from the child's output either way.
    fn of(colour: Colour) -> Self {
        if colour == Colour::None {
            return Self {
                base: "\x1b[0;7m".into(),
                accent: "\x1b[1m".into(),
                plain: "\x1b[22m".into(),
                dim: "\x1b[2m".into(),
            };
        }
        let on = |rgb, foreground| colour.params(rgb, foreground);
        Self {
            base: format!("\x1b[0;{};{}m", on(BACKGROUND, false), on(TEXT, true)),
            accent: format!("\x1b[1;{}m", on(ACCENT, true)),
            plain: format!("\x1b[22;{}m", on(TEXT, true)),
            dim: format!("\x1b[{}m", on(DIM, true)),
        }
    }
}

/// `text` as it can sit in the row: no control characters (a daemon's message or a lock's
/// reason is data, and an escape or a newline in it would act on the terminal), cut to
/// `room` cells.
fn fit(text: &str, room: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars().filter(|c| !c.is_control()) {
        let cells = char_width(c);
        if used + cells > room {
            break;
        }
        out.push(c);
        used += cells;
    }
    (out, used)
}

impl Bar {
    /// The row's text for a terminal `width` cells wide, cut to fit; segments are split by a dim bar.
    #[must_use]
    pub fn line(&self, width: u16, colour: Colour) -> String {
        let styles = Styles::of(colour);
        let width = usize::from(width);
        let mut out = String::new();
        let mut used = 0;
        for (index, segment) in self.segments.iter().enumerate() {
            let separator = if index == 0 { " " } else { "  │  " };
            let (sep, sep_cells) = fit(separator, width.saturating_sub(used));
            used += sep_cells;
            let (text, text_cells) = fit(segment, width.saturating_sub(used));
            used += text_cells;
            let ink = if index == 0 {
                &styles.accent
            } else {
                &styles.plain
            };
            let _ = write!(out, "{}{sep}{ink}{text}", styles.dim);
            if used >= width {
                break;
            }
        }
        let _ = write!(
            out,
            "{}{}",
            styles.base,
            " ".repeat(width.saturating_sub(used))
        );
        out
    }

    /// Draw the bar on `row` (1-based) and put the cursor and attributes back.
    #[must_use]
    pub fn draw(
        &self,
        row: u16,
        width: u16,
        colour: Colour,
        cursor: (u16, u16),
        attributes: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[?2026h");
        out.extend_from_slice(
            format!("\x1b[{row};1H{}\x1b[2K", Styles::of(colour).base).as_bytes(),
        );
        out.extend_from_slice(self.line(width, colour).as_bytes());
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
        let wide = visible(&bar.line(60, Colour::Truecolor));
        assert_eq!(wide.chars().count(), 60);
        assert!(wide.starts_with(" ● gramini  │  5h 23%  │  ⌥Z menu"));
        let narrow = visible(&bar.line(14, Colour::Truecolor));
        assert_eq!(narrow.chars().count(), 14);
        assert!(narrow.starts_with(" ● gramini  │"));
    }

    #[test]
    fn draws_in_a_frame_and_puts_the_cursor_back_where_the_shadow_has_it() {
        let bar = Bar {
            segments: vec!["x".into()],
        };
        let drawn =
            String::from_utf8(bar.draw(24, 20, Colour::Truecolor, (4, 9), b"\x1b[1m")).unwrap();
        assert!(drawn.starts_with("\x1b[?2026h\x1b[24;1H"));
        assert!(drawn.ends_with("\x1b[0m\x1b[5;10H\x1b[1m\x1b[?2026l"));
        assert!(
            !drawn.contains("\x1b7") && !drawn.contains("\x1b8"),
            "never the terminal's save-cursor slot"
        );
    }

    /// What the daemon says (an error, a lock's reason) is data: an escape or a newline in it
    /// never acts on the terminal.
    #[test]
    fn control_characters_never_reach_the_bar() {
        let bar = Bar {
            segments: vec!["failed: x\x1b[2J\x1b]0;t\x07y\nz\u{9b}2J\x7f".into()],
        };
        let line = bar.line(80, Colour::Truecolor);
        assert!(
            !line.contains("\x1b[2J") && !line.contains('\n'),
            "{line:?}"
        );
        assert!(!line.contains('\u{9b}') && !line.contains('\x7f') && !line.contains('\x07'));
        let escapes = line.matches('\x1b').count();
        let ours = Bar::default()
            .line(80, Colour::Truecolor)
            .matches('\x1b')
            .count();
        assert!(escapes > ours, "the bar's own styling is there");
        assert!(
            visible(&line).contains("failed: x[2J]0;tyz2J"),
            "the text stays, harmless: {:?}",
            visible(&line)
        );
    }

    /// Cells, not characters: a wide character takes two, and the row never overflows.
    #[test]
    fn the_row_is_measured_in_cells() {
        let bar = Bar {
            segments: vec!["日本語日本語".into()],
        };
        for width in [5u16, 6, 7, 20] {
            let line = bar.line(width, Colour::Truecolor);
            let cells: usize = visible(&line).chars().map(char_width).sum();
            assert_eq!(
                cells,
                usize::from(width),
                "width {width}: {:?}",
                visible(&line)
            );
        }
    }

    /// `NO_COLOR` and `TERM=dumb` get no colour codes at all, and a 256-colour terminal never
    /// sees a `38;2` truecolor sequence it would misread.
    #[test]
    fn the_bar_follows_the_terminal_s_colour() {
        let bar = Bar {
            segments: vec!["● work".into(), "5h 7%".into()],
        };
        let none = bar.line(40, Colour::None);
        assert!(
            !none.contains(";2;") && !none.contains("38;") && !none.contains("48;"),
            "{none:?}"
        );
        assert!(
            none.contains("\x1b[0;7m"),
            "reverse video marks the row: {none:?}"
        );
        let palette = bar.line(40, Colour::Palette256);
        assert!(
            palette.contains("38;5;") && !palette.contains("38;2;"),
            "{palette:?}"
        );
        let truecolor = bar.line(40, Colour::Truecolor);
        assert!(truecolor.contains("38;2;200;200;208"), "{truecolor:?}");
    }
}
