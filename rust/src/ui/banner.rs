//! The wordmark shown on interactive launches (Node's ui/font.js and
//! ui/banner.js): "zclaude" drawn from a pixel font with half-block
//! characters, two square pixels per cell, a left-to-right gradient per half
//! and a one-pixel drop shadow. Truecolor when the terminal says so, else the
//! nearest of the 256 colours, else plain glyphs without the shadow; under
//! 69 columns, one line.

use crate::model::cli::Style;
use crate::model::env::Env;

/// Every glyph is 12 pixels tall: rows 0-3 hold ascenders, rows 4-11 the x-height.
pub const GLYPH_HEIGHT: usize = 12;

const Z: [&str; 12] = [
    "........", "........", "........", "........", "########", "########", ".....###", "....###.",
    "..###...", ".###....", "########", "########",
];
const C: [&str; 12] = [
    "........", "........", "........", "........", "..######", ".#######", "###.....", "##......",
    "##......", "###.....", ".#######", "..######",
];
const L: [&str; 12] = [
    "###..", "###..", ".##..", ".##..", ".##..", ".##..", ".##..", ".##..", ".##..", ".##..",
    ".####", "..###",
];
const A: [&str; 12] = [
    "........", "........", "........", "........", ".######.", "########", "##....##", "##....##",
    "##....##", "###..###", "########", ".####.##",
];
const U: [&str; 12] = [
    "........", "........", "........", "........", "##....##", "##....##", "##....##", "##....##",
    "##....##", "###..###", "########", ".####.##",
];
const D: [&str; 12] = [
    "......##", "......##", "......##", "......##", ".#######", "########", "##....##", "##....##",
    "##....##", "###..###", "########", ".####.##",
];
const E: [&str; 12] = [
    "........", "........", "........", "........", "..####..", ".######.", "##....##", "########",
    "########", "##......", ".#######", "..######",
];

fn glyph(letter: char) -> Option<&'static [&'static str; 12]> {
    match letter {
        'z' => Some(&Z),
        'c' => Some(&C),
        'l' => Some(&L),
        'a' => Some(&A),
        'u' => Some(&U),
        'd' => Some(&D),
        'e' => Some(&E),
        _ => None,
    }
}

/// The colour groups: the "z" and the "claude" halves get their own gradients.
pub const GROUP_Z: i8 = 1;
pub const GROUP_CLAUDE: i8 = 2;
const SHADOW: i8 = -1;

pub type Rgb = [u8; 3];

pub const PALETTE_Z: [Rgb; 2] = [[94, 196, 255], [124, 138, 255]];
pub const PALETTE_CLAUDE: [Rgb; 2] = [[255, 184, 108], [236, 102, 84]];
pub const PALETTE_SHADOW: Rgb = [74, 74, 86];

const LETTER_GAP: usize = 2;
const WORD_GAP: usize = 3;

/// A pixel of a grid (empty outside it).
fn at(grid: &[Vec<i8>], y: usize, x: usize) -> i8 {
    grid.get(y).and_then(|row| row.get(x)).copied().unwrap_or(0)
}

/// Set a pixel of a grid (nothing outside it).
fn put(grid: &mut [Vec<i8>], y: usize, x: usize, value: i8) {
    if let Some(pixel) = grid.get_mut(y).and_then(|row| row.get_mut(x)) {
        *pixel = value;
    }
}

/// JavaScript's `Math.round` of a colour channel, held to 0..=255.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn round_u8(value: f64) -> u8 {
    (value + 0.5).floor().clamp(0.0, 255.0) as u8
}

/// A laid-out word: a grid where 0 is empty, a group id a letter pixel and -1 a shadow pixel.
pub struct Layout {
    pub grid: Vec<Vec<i8>>,
    pub width: usize,
    pub height: usize,
    /// Where each group's columns start and end.
    pub spans: Vec<(i8, usize, usize)>,
}

/// Lay out the wordmark, with its shadow or without.
#[must_use]
pub fn layout(shadow: bool) -> Layout {
    let parts = [("z", GROUP_Z), ("claude", GROUP_CLAUDE)];
    let mut columns: Vec<Option<Vec<i8>>> = Vec::new();
    let mut spans = Vec::new();
    for (part_index, (text, group)) in parts.iter().enumerate() {
        if part_index > 0 {
            columns.extend(std::iter::repeat_n(None, WORD_GAP));
        }
        let start = columns.len();
        for (letter_index, letter) in text.chars().enumerate() {
            let rows = glyph(letter).unwrap_or(&Z);
            if letter_index > 0 {
                columns.extend(std::iter::repeat_n(None, LETTER_GAP));
            }
            for x in 0..rows.first().map_or(0, |row| row.len()) {
                columns.push(Some(
                    rows.iter()
                        .map(|row| {
                            if row.as_bytes().get(x) == Some(&b'#') {
                                *group
                            } else {
                                0
                            }
                        })
                        .collect(),
                ));
            }
        }
        spans.push((*group, start, columns.len()));
    }
    let extra = usize::from(shadow);
    let width = columns.len() + extra;
    let height = GLYPH_HEIGHT + extra;
    let mut grid = vec![vec![0i8; width]; height];
    for (x, column) in columns.iter().enumerate() {
        let Some(column) = column else {
            continue;
        };
        for (y, value) in column.iter().enumerate() {
            if *value != 0 {
                put(&mut grid, y, x, *value);
            }
        }
    }
    if shadow {
        for y in (1..height).rev() {
            for x in (1..width).rev() {
                if at(&grid, y, x) == 0 && at(&grid, y - 1, x - 1) > 0 {
                    put(&mut grid, y, x, SHADOW);
                }
            }
        }
    }
    Layout {
        grid,
        width,
        height,
        spans,
    }
}

fn mix(from: Rgb, to: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| round_u8(f64::from(a) + (f64::from(b) - f64::from(a)) * t);
    let ([fr, fg, fb], [tr, tg, tb]) = (from, to);
    [channel(fr, tr), channel(fg, tg), channel(fb, tb)]
}

/// The colour of a pixel at column `x`, or `None` when it is empty.
#[must_use]
pub fn pixel_color(value: i8, x: usize, spans: &[(i8, usize, usize)]) -> Option<Rgb> {
    if value == 0 {
        return None;
    }
    if value == SHADOW {
        return Some(PALETTE_SHADOW);
    }
    let palette = if value == GROUP_Z {
        PALETTE_Z
    } else {
        PALETTE_CLAUDE
    };
    let (_, start, end) = spans.iter().find(|(group, _, _)| *group == value)?;
    let cells = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
    let t = if end - start > 1 {
        cells(x - start) / cells(end - start - 1)
    } else {
        0.0
    };
    let [from, to] = palette;
    Some(mix(from, to, t))
}

/// The banner's width in cells.
#[must_use]
pub fn banner_width() -> usize {
    layout(true).width
}

/// A terminal narrower than this gets the one-line banner.
#[must_use]
pub fn min_columns() -> usize {
    banner_width() + 2
}

/// How much colour the banner draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    None,
    /// The nearest of the terminal's 256 colours.
    Palette256,
    Truecolor,
}

/// Node's `colorMode`: none when colour is off; truecolor when `COLORTERM`
/// says so or `FORCE_COLOR=3`; else 256.
#[must_use]
pub fn color_mode(env: &Env, stdout_is_terminal: bool) -> Mode {
    if !crate::model::cli::color_enabled_on(stdout_is_terminal, env) {
        return Mode::None;
    }
    let colorterm = env.get("COLORTERM").unwrap_or_default().to_lowercase();
    if colorterm == "truecolor" || colorterm == "24bit" || env.get("FORCE_COLOR") == Some("3") {
        return Mode::Truecolor;
    }
    Mode::Palette256
}

/// Nearest xterm-256 palette index for an RGB triple.
#[must_use]
pub fn rgb_to_256(rgb: Rgb) -> u8 {
    let [r, g, b] = rgb;
    if r == g && g == b {
        if r < 8 {
            return 16;
        }
        if r > 248 {
            return 231;
        }
        return round_u8((f64::from(r) - 8.0) / 247.0 * 24.0) + 232;
    }
    let level = |v: u8| round_u8(f64::from(v) / 255.0 * 5.0);
    16 + 36 * level(r) + 6 * level(g) + level(b)
}

fn sgr(rgb: Rgb, foreground: bool, mode: Mode) -> String {
    let code = if foreground { 38 } else { 48 };
    match mode {
        Mode::Truecolor => format!("\u{1b}[{code};2;{};{};{}m", rgb[0], rgb[1], rgb[2]),
        _ => format!("\u{1b}[{code};5;{}m", rgb_to_256(rgb)),
    }
}

/// One terminal cell from its top and bottom pixel colours.
fn cell(top: Option<Rgb>, bottom: Option<Rgb>, mode: Mode) -> String {
    const UPPER: &str = "▀";
    const LOWER: &str = "▄";
    const FULL: &str = "█";
    const RESET: &str = "\u{1b}[0m";
    match (top, bottom) {
        (None, None) => " ".to_owned(),
        (Some(top), None) => format!("{}{UPPER}{RESET}", sgr(top, true, mode)),
        (None, Some(bottom)) => format!("{}{LOWER}{RESET}", sgr(bottom, true, mode)),
        (Some(top), Some(bottom)) if top == bottom => {
            format!("{}{FULL}{RESET}", sgr(top, true, mode))
        }
        (Some(top), Some(bottom)) => format!(
            "{}{}{UPPER}{RESET}",
            sgr(top, true, mode),
            sgr(bottom, false, mode)
        ),
    }
}

/// The wordmark in plain glyphs, no shadow.
#[must_use]
pub fn banner_rows() -> Vec<String> {
    let laid = layout(false);
    let mut rows = Vec::new();
    for y in (0..laid.height).step_by(2) {
        let mut line = String::new();
        for x in 0..laid.width {
            let top = at(&laid.grid, y, x) > 0;
            let bottom = y + 1 < laid.height && at(&laid.grid, y + 1, x) > 0;
            line.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        rows.push(line);
    }
    rows
}

/// The wordmark with its gradients and shadow.
#[must_use]
pub fn colored_rows(mode: Mode) -> Vec<String> {
    let laid = layout(true);
    let mut rows = Vec::new();
    for y in (0..laid.height).step_by(2) {
        let mut line = String::new();
        for x in 0..laid.width {
            let top = pixel_color(at(&laid.grid, y, x), x, &laid.spans);
            let bottom = (y + 1 < laid.height)
                .then(|| pixel_color(at(&laid.grid, y + 1, x), x, &laid.spans))
                .flatten();
            line.push_str(&cell(top, bottom, mode));
        }
        rows.push(super::ansi::trim_end(&line).to_owned());
    }
    rows
}

/// The whole banner: the wordmark and the tagline, for a terminal `columns`
/// wide, as text for the stream (the caller writes it).
#[must_use]
pub fn render_banner(columns: usize, mode: Mode, version: &str) -> String {
    let colored = mode != Mode::None;
    let tint = |text: &str| {
        if colored {
            format!("{}{text}\u{1b}[0m", Style::Grey.code())
        } else {
            text.to_owned()
        }
    };
    let tagline =
        format!("v{version} · several accounts, one session across them · Anthropic + Z.ai");
    if columns < min_columns() {
        if !colored {
            return format!("zclaude  {tagline}\n");
        }
        let z = format!("{}z\u{1b}[0m", sgr(PALETTE_Z[0], true, mode));
        let claude = format!("{}claude\u{1b}[0m", sgr(PALETTE_CLAUDE[1], true, mode));
        return format!("{z}{claude}  {}{}", tint(&tagline), "\n");
    }
    let rows = if colored {
        colored_rows(mode)
    } else {
        banner_rows()
            .iter()
            .map(|row| super::ansi::trim_end(row).to_owned())
            .collect()
    };
    format!("\n{}\n\n{}\n\n", rows.join("\n"), tint(&tagline))
}

/// Print the banner on an interactive launch: on a terminal only, and not
/// with `--no-banner` or `ZCLAUDE_NO_BANNER` (cli.js `cmdLaunch`).
pub fn print_banner(env: &Env, no_banner: bool) {
    use std::io::Write as _;
    if no_banner || env.flag("ZCLAUDE_NO_BANNER") {
        return;
    }
    let mut stdout = std::io::stdout();
    if !std::io::IsTerminal::is_terminal(&stdout) {
        return;
    }
    let columns = terminal_size::terminal_size().map_or(80, |(w, _)| usize::from(w.0));
    let mode = color_mode(env, true);
    let text = render_banner(columns, mode, env!("CARGO_PKG_VERSION"));
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wordmark_is_67_cells_wide_and_13_pixels_tall() {
        assert_eq!(banner_width(), 67);
        assert_eq!(min_columns(), 69);
        assert_eq!(layout(true).height, 13);
        assert_eq!(banner_rows().len(), 6, "no shadow row");
        assert_eq!(colored_rows(Mode::Palette256).len(), 7);
    }

    #[test]
    fn grey_finds_its_cube_and_its_ramp() {
        assert_eq!(rgb_to_256([0, 0, 0]), 16);
        assert_eq!(rgb_to_256([255, 255, 255]), 231);
        assert_eq!(rgb_to_256([100, 100, 100]), 241);
        assert_eq!(rgb_to_256([94, 196, 255]), 117);
    }

    #[test]
    fn a_narrow_terminal_gets_one_line() {
        assert_eq!(
            render_banner(40, Mode::None, "1.0.0"),
            "zclaude  v1.0.0 · several accounts, one session across them · Anthropic + Z.ai\n"
        );
        let colored = render_banner(40, Mode::Truecolor, "1.0.0");
        assert!(colored.starts_with("\u{1b}[38;2;94;196;255mz\u{1b}[0m\u{1b}[38;2;236;102;84mclaude\u{1b}[0m  \u{1b}[90mv1.0.0"));
    }

    #[test]
    fn the_mode_follows_the_terminal_and_the_environment() {
        let plain = Env::from_pairs([("NO_COLOR", "1")]);
        assert_eq!(color_mode(&plain, true), Mode::None);
        assert_eq!(color_mode(&Env::default(), false), Mode::None);
        assert_eq!(color_mode(&Env::default(), true), Mode::Palette256);
        assert_eq!(
            color_mode(&Env::from_pairs([("COLORTERM", "truecolor")]), true),
            Mode::Truecolor
        );
        assert_eq!(
            color_mode(&Env::from_pairs([("FORCE_COLOR", "3")]), false),
            Mode::Truecolor
        );
    }
}
