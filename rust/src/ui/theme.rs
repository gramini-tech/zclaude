//! Inquirer's theme (@inquirer/core theme.js): the `?` and the tick, and the
//! styles a prompt's words are drawn in, with the codes Node's `styleText`
//! writes (a colour closes with 39, bold and dim with 22). A theme is either
//! coloured or plain: `styleText` colours when `FORCE_COLOR` is set to
//! anything but 0, otherwise when stdout is a terminal.

use std::fmt::Write as _;

use crate::model::cli::Style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Blue,
    Green,
    Bold,
    Cyan,
    Dim,
    Red,
    Yellow,
}

impl Ink {
    fn codes(self) -> (&'static str, &'static str) {
        match self {
            Self::Blue => ("34", "39"),
            Self::Green => ("32", "39"),
            Self::Bold => ("1", "22"),
            Self::Cyan => ("36", "39"),
            Self::Dim => ("2", "22"),
            Self::Red => ("31", "39"),
            Self::Yellow => ("33", "39"),
        }
    }
}

/// Whether a prompt's own words are coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub colour: bool,
}

impl Theme {
    /// Whether `styleText` colours its text for a stdout that is (or is not) a
    /// terminal: the one colour decision of the command line (`NO_COLOR` first,
    /// then `FORCE_COLOR`, then the terminal and `TERM=dumb`), as the banner and the
    /// log take it.
    #[must_use]
    pub fn detect(env: &crate::model::env::Env, stdout_is_terminal: bool) -> Self {
        Self {
            colour: super::terminal::Colour::for_terminal(env, stdout_is_terminal).on(),
        }
    }

    #[must_use]
    pub fn plain() -> Self {
        Self { colour: false }
    }

    #[must_use]
    pub fn text(&self, ink: Ink, text: &str) -> String {
        let (open, close) = self.ink(ink);
        if open.is_empty() {
            return text.to_owned();
        }
        format!("\u{1b}[{open}m{text}\u{1b}[{close}m")
    }

    /// The codes a text in `ink` is opened and closed with (none, for a plain theme), for
    /// a caller that sets the ink before text of its own cutting.
    #[must_use]
    pub fn ink(&self, ink: Ink) -> (&'static str, &'static str) {
        if self.colour { ink.codes() } else { ("", "") }
    }

    /// A status view's style in the theme's inks: what the bar and the host's menu say in the
    /// look of the prompts, where the views' own codes (`cli::paint`) are the tables'.
    #[must_use]
    pub fn styled(&self, text: &str, style: Style) -> String {
        if !self.colour {
            return text.to_owned();
        }
        let ink = match style {
            Style::Red => Ink::Red,
            Style::Green => Ink::Green,
            Style::Yellow => Ink::Yellow,
            Style::Cyan => Ink::Cyan,
            Style::Dim | Style::Grey => Ink::Dim,
            Style::Bold | Style::White => Ink::Bold,
        };
        self.text(ink, text)
    }

    /// The prefix of an unfinished prompt.
    #[must_use]
    pub fn prefix_idle(&self) -> String {
        self.text(Ink::Blue, "?")
    }

    /// The prefix of a settled one (figures.tick on a Unix terminal).
    #[must_use]
    pub fn prefix_done(&self) -> String {
        self.text(Ink::Green, "✔")
    }

    /// The spinner frames, shown after 300 ms of loading and then every 80 ms.
    #[must_use]
    pub fn spinner(&self) -> Vec<String> {
        ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
            .iter()
            .map(|frame| self.text(Ink::Yellow, frame))
            .collect()
    }

    #[must_use]
    pub fn answer(&self, text: &str) -> String {
        self.text(Ink::Cyan, text)
    }

    #[must_use]
    pub fn message(&self, text: &str) -> String {
        self.text(Ink::Bold, text)
    }

    #[must_use]
    pub fn error(&self, text: &str) -> String {
        self.text(Ink::Red, &format!("> {text}"))
    }

    #[must_use]
    pub fn default_answer(&self, text: &str) -> String {
        self.text(Ink::Dim, &format!("({text})"))
    }

    #[must_use]
    pub fn help(&self, text: &str) -> String {
        self.text(Ink::Dim, text)
    }

    #[must_use]
    pub fn highlight(&self, text: &str) -> String {
        self.text(Ink::Cyan, text)
    }

    #[must_use]
    pub fn key(&self, text: &str) -> String {
        self.text(Ink::Cyan, &self.text(Ink::Bold, &format!("<{text}>")))
    }

    /// "↑↓ navigate • ⏎ select": each key bold, its action dim, a dim dot between.
    #[must_use]
    pub fn keys_help_tip(&self, keys: &[(&str, &str)]) -> String {
        let mut out = String::new();
        for (n, (key, action)) in keys.iter().enumerate() {
            if n > 0 {
                let _ = write!(out, "{}", self.text(Ink::Dim, " • "));
            }
            let _ = write!(
                out,
                "{} {}",
                self.text(Ink::Bold, key),
                self.text(Ink::Dim, action)
            );
        }
        out
    }

    /// A select's extra styles: a disabled row dim, the highlighted row's description cyan.
    #[must_use]
    pub fn description(&self, text: &str) -> String {
        self.text(Ink::Cyan, text)
    }

    /// A separator line: fourteen `─`, dim (inquirer joins fifteen blanks with the line character).
    #[must_use]
    pub fn separator(&self) -> String {
        self.text(Ink::Dim, &"─".repeat(14))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;

    #[test]
    fn styles_use_the_codes_style_text_writes() {
        let theme = Theme { colour: true };
        assert_eq!(theme.text(Ink::Bold, "x"), "\u{1b}[1mx\u{1b}[22m");
        assert_eq!(theme.text(Ink::Cyan, "x"), "\u{1b}[36mx\u{1b}[39m");
        assert_eq!(theme.prefix_done(), "\u{1b}[32m✔\u{1b}[39m");
        assert_eq!(
            theme.keys_help_tip(&[("↑↓", "navigate"), ("⏎", "select")]),
            "\u{1b}[1m↑↓\u{1b}[22m \u{1b}[2mnavigate\u{1b}[22m\u{1b}[2m • \u{1b}[22m\u{1b}[1m⏎\u{1b}[22m \u{1b}[2mselect\u{1b}[22m"
        );
        assert_eq!(theme.key("x"), "\u{1b}[36m\u{1b}[1m<x>\u{1b}[22m\u{1b}[39m");
    }

    #[test]
    fn a_plain_theme_writes_the_words_alone() {
        let theme = Theme::plain();
        assert_eq!(theme.error("bad"), "> bad");
        assert_eq!(theme.default_answer("work"), "(work)");
        assert_eq!(theme.keys_help_tip(&[("↑↓", "navigate")]), "↑↓ navigate");
    }

    #[test]
    fn a_view_s_style_is_the_theme_s_ink() {
        let plain = Theme::plain();
        assert_eq!(plain.styled("x", Style::Cyan), "x");
        assert_eq!(plain.ink(Ink::Bold), ("", ""));
        let theme = Theme { colour: true };
        assert_eq!(theme.styled("x", Style::Grey), "\u{1b}[2mx\u{1b}[22m");
        assert_eq!(theme.styled("x", Style::Cyan), "\u{1b}[36mx\u{1b}[39m");
        assert_eq!(theme.ink(Ink::Cyan), ("36", "39"));
    }

    #[test]
    fn colour_is_the_one_decision_every_word_takes() {
        assert!(!Theme::detect(&Env::from_pairs([("FORCE_COLOR", "0")]), true).colour);
        assert!(Theme::detect(&Env::default(), true).colour);
        assert!(!Theme::detect(&Env::default(), false).colour);
        assert!(!Theme::detect(&Env::from_pairs([("NO_COLOR", "1")]), true).colour);
        assert!(!Theme::detect(&Env::from_pairs([("TERM", "dumb")]), true).colour);
        assert!(
            !Theme::detect(
                &Env::from_pairs([("FORCE_COLOR", "1"), ("NO_COLOR", "1")]),
                true
            )
            .colour,
            "NO_COLOR wins over FORCE_COLOR, as for the banner and the log"
        );
        assert!(
            Theme::detect(&Env::from_pairs([("FORCE_COLOR", "false")]), true).colour,
            "only 0 turns colour off"
        );
    }
}
