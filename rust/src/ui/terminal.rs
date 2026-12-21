//! What the prompts and the host both ask of the terminal: how big it is, raw
//! mode for as long as a scope lasts, and whether it takes colour and how many.
//! One answer each, here, for every caller.

use crate::model::env::Env;

/// The terminal's size as (columns, rows), or `(80, 24)` when it has none: not a terminal,
/// or a tty without a window size set (`docker -t`, some ssh), which reports 0 by 0.
#[must_use]
pub fn size() -> (u16, u16) {
    size_from(crate::model::view::terminal_dimensions())
}

/// What a reported size comes to: a zero in either direction is no size.
#[must_use]
pub fn size_from(reported: Option<(u16, u16)>) -> (u16, u16) {
    match reported {
        Some((cols, rows)) if cols > 0 && rows > 0 => (cols, rows),
        _ => (80, 24),
    }
}

/// The terminal's columns, for wrapping.
#[must_use]
pub fn columns() -> Option<usize> {
    crate::model::view::terminal_dimensions().map(|(cols, _)| usize::from(cols))
}

/// Raw mode, put back however the scope ends.
pub struct RawMode(#[allow(dead_code)] pub bool);

impl RawMode {
    /// stdin in raw mode; `Err` when it could not be set (not a terminal, or the
    /// terminal refused), leaving the mode as it was.
    pub fn enter() -> std::io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(Self(true))
    }

    /// Whether stdin is a terminal the mode can be set on.
    #[must_use]
    pub fn is_terminal() -> bool {
        std::io::IsTerminal::is_terminal(&std::io::stdin())
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// The colour a terminal takes: none, the nearest of 256, or truecolor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    None,
    Palette256,
    Truecolor,
}

impl Colour {
    /// Whether a prompt's own words are coloured (a `Colour` other than none).
    #[must_use]
    pub fn on(self) -> bool {
        self != Self::None
    }

    /// `COLORTERM` says truecolor, or `FORCE_COLOR=3`.
    #[must_use]
    pub fn for_terminal(env: &Env, is_terminal: bool) -> Self {
        if !crate::model::cli::color_enabled_on(is_terminal, env)
            || env
                .get("NODE_DISABLE_COLORS")
                .is_some_and(|v| !v.is_empty())
        {
            return Self::None;
        }
        let colorterm = env.get("COLORTERM").unwrap_or_default().to_lowercase();
        if colorterm == "truecolor" || colorterm == "24bit" || env.get("FORCE_COLOR") == Some("3") {
            Self::Truecolor
        } else {
            Self::Palette256
        }
    }

    /// The nearest xterm-256 palette index for an RGB triple.
    #[must_use]
    pub fn rgb_to_256(rgb: [u8; 3]) -> u8 {
        crate::ui::banner::rgb_to_256(rgb)
    }

    /// A colour as SGR parameters (`38;2;r;g;b`), for the foreground or the background.
    #[must_use]
    pub fn params(self, rgb: [u8; 3], foreground: bool) -> String {
        let code = if foreground { 38 } else { 48 };
        match self {
            Self::Truecolor => format!("{code};2;{};{};{}", rgb[0], rgb[1], rgb[2]),
            Self::Palette256 => format!("{code};5;{}", Self::rgb_to_256(rgb)),
            Self::None => String::new(),
        }
    }

    /// A colour as a whole SGR sequence.
    #[must_use]
    pub fn sgr(self, rgb: [u8; 3], foreground: bool) -> String {
        match self.params(rgb, foreground) {
            params if params.is_empty() => String::new(),
            params => format!("\u{1b}[{params}m"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_colour_decision_for_prompts_banner_and_host() {
        for (env, terminal, colour) in [
            // NO_COLOR wins over FORCE_COLOR, for the prompts as for the banner and the log.
            (
                Env::from_pairs([("FORCE_COLOR", "1"), ("NO_COLOR", "1")]),
                false,
                false,
            ),
            (
                Env::from_pairs([("FORCE_COLOR", "0"), ("COLORTERM", "truecolor")]),
                true,
                false,
            ),
            (Env::from_pairs([("FORCE_COLOR", "3")]), false, true),
            (Env::default(), true, true),
            (Env::default(), false, false),
            (Env::from_pairs([("NO_COLOR", "1")]), true, false),
            (Env::from_pairs([("TERM", "dumb")]), true, false),
            (Env::from_pairs([("NODE_DISABLE_COLORS", "1")]), true, false),
            // Only 0 turns colour off; `false` does not (as the banner and the log read it).
            (Env::from_pairs([("FORCE_COLOR", "false")]), true, true),
        ] {
            assert_eq!(
                Colour::for_terminal(&env, terminal).on(),
                colour,
                "{env:?} terminal={terminal}"
            );
        }
        assert_eq!(
            Colour::for_terminal(&Env::from_pairs([("COLORTERM", "24bit")]), true),
            Colour::Truecolor
        );
        assert_eq!(
            Colour::Palette256.sgr([22, 21, 28], false),
            "\u{1b}[48;5;17m"
        );
        assert_eq!(Colour::None.sgr([1, 2, 3], true), "");
        assert_eq!(Colour::Truecolor.sgr([1, 2, 3], true), "\u{1b}[38;2;1;2;3m");
    }

    #[test]
    fn a_size_of_zero_is_no_size() {
        assert_eq!(
            size_from(Some((0, 0))),
            (80, 24),
            "a tty with no window size set"
        );
        assert_eq!(size_from(Some((120, 0))), (80, 24));
        assert_eq!(size_from(Some((0, 40))), (80, 24));
        assert_eq!(size_from(None), (80, 24));
        assert_eq!(size_from(Some((120, 40))), (120, 40));
    }
}
