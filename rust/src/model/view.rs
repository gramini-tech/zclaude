//! The look of cdeck's status views (Node's ui/panel.js): a bold title, label
//! and value rows in two aligned columns each with the one command that
//! changes it in grey at its end, notes in yellow, a grey hint. Also what
//! every view shares: how wide the terminal is, and the marks it is drawn with.

use crate::model::cli::{self, Stream, Style};
use crate::model::env::Env;

/// Wide enough for the longest label any view uses ("helpers", "sessions").
const LABEL: usize = 9;

/// The width assumed when neither the terminal nor the environment says.
const DEFAULT_COLUMNS: usize = 80;

/// The terminal's size as (columns, rows), as stdout's terminal reports it; none for a pipe,
/// or a tty with no window size set (`docker -t`, some ssh), which reports 0 by 0. The one
/// reader of the terminal's size: the screens, the prompts and the host all come here.
#[must_use]
pub fn terminal_dimensions() -> Option<(u16, u16)> {
    terminal_size::terminal_size()
        .map(|(width, height)| (width.0, height.0))
        .filter(|(cols, rows)| *cols > 0 && *rows > 0)
}

/// How wide the terminal is: `CLI_WIDTH` when set (the screens' own knob), else
/// the terminal when stdout is one, else `COLUMNS` (a pipe, a pager), else the
/// conventional 80. The one home of the terminal's width.
#[must_use]
pub fn columns(env: &Env) -> usize {
    let stated = |name: &str| {
        env.pick(name)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|width| *width > 0)
    };
    stated("CLI_WIDTH")
        .or_else(|| {
            std::io::IsTerminal::is_terminal(&std::io::stdout())
                .then(terminal_dimensions)
                .flatten()
                .map(|(width, _)| usize::from(width))
        })
        .or_else(|| stated("COLUMNS"))
        .unwrap_or(DEFAULT_COLUMNS)
}

/// The marks a status view is drawn with. A terminal that takes colour gets
/// the usual ones; a pipe, `NO_COLOR` or a dumb terminal gets ASCII, and its
/// gauge says how full a window is by what it is filled with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    /// A gauge's filled cell below 60%, from 60%, and from 85% (the colour thresholds).
    pub filled: (char, char, char),
    pub empty: char,
    /// The session dot for a working, an idle and an untracked session.
    pub dots: (char, char, char),
    /// The tick before the active account's row.
    pub tick: &'static str,
    /// Before a row's command.
    pub arrow: &'static str,
    /// After a name that was cut.
    pub more: &'static str,
    /// In a cell with no reading.
    pub dash: char,
    /// In a row whose reading is still being fetched.
    pub checking: &'static str,
}

pub const UNICODE: Marks = Marks {
    filled: ('█', '█', '█'),
    empty: '░',
    dots: ('●', '○', '·'),
    tick: "✓ ",
    arrow: "→",
    more: "…",
    dash: '–',
    checking: "checking…",
};

pub const ASCII: Marks = Marks {
    filled: ('=', '*', '#'),
    empty: '-',
    dots: ('*', 'o', '.'),
    tick: "* ",
    arrow: "->",
    more: "~",
    dash: '-',
    checking: "checking...",
};

impl Marks {
    /// The marks for stdout as it is: Unicode with colour, ASCII without.
    #[must_use]
    pub fn for_stdout() -> Self {
        if cli::color_enabled(Stream::Stdout, &Env::process()) {
            UNICODE
        } else {
            ASCII
        }
    }

    /// The filled cell for a window `pct` full.
    #[must_use]
    pub const fn filled_at(self, pct: f64) -> char {
        match level(pct) {
            2 => self.filled.2,
            1 => self.filled.1,
            _ => self.filled.0,
        }
    }
}

/// 0 under 60%, 1 from 60%, 2 from 85%: the same thresholds as the editor's bars.
const fn level(pct: f64) -> usize {
    if pct >= 85.0 {
        2
    } else if pct >= 60.0 {
        1
    } else {
        0
    }
}

/// Text for stdout, coloured only when stdout is a terminal.
#[must_use]
pub fn style(text: &str, how: Style) -> String {
    cli::paint(text, how, Stream::Stdout)
}

/// A view as lines joined with newlines, in the marks for stdout; empty when it has nothing to say.
#[must_use]
pub fn render(title: Option<&str>, rows: &[Row], notes: &[String], hint: Option<&str>) -> String {
    render_with(&Marks::for_stdout(), title, rows, notes, hint)
}

/// One row of a view.
pub struct Row {
    pub label: &'static str,
    pub value: String,
    /// The command that changes it, shown in grey after the value.
    pub action: Option<String>,
}

impl Row {
    #[must_use]
    pub fn new(label: &'static str, value: impl Into<String>, action: Option<&str>) -> Self {
        Self {
            label,
            value: value.into(),
            action: action.map(str::to_owned),
        }
    }
}

/// The length of a text without its colour codes.
#[must_use]
pub(crate) fn visible_len(text: &str) -> usize {
    let mut shown = 0;
    let mut in_escape = false;
    for c in text.chars() {
        match (in_escape, c) {
            (false, '\u{1b}') => in_escape = true,
            (true, 'm') => in_escape = false,
            (false, _) => shown += 1,
            (true, _) => {}
        }
    }
    shown
}

/// A view as lines joined with newlines in the given marks; empty when it has nothing to say.
#[must_use]
pub fn render_with(
    marks: &Marks,
    title: Option<&str>,
    rows: &[Row],
    notes: &[String],
    hint: Option<&str>,
) -> String {
    // Actions line up in a column of their own, after the widest value.
    let value_width = rows
        .iter()
        .filter(|r| r.action.is_some())
        .map(|r| visible_len(&r.value))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<String> = Vec::new();
    if let Some(title) = title {
        lines.push(style(title, Style::Bold));
    }
    for row in rows {
        let (value, action) = match &row.action {
            Some(action) => (
                format!(
                    "{}{}",
                    row.value,
                    " ".repeat(value_width.saturating_sub(visible_len(&row.value)))
                ),
                format!(
                    "   {}",
                    style(&format!("{} {action}", marks.arrow), Style::Grey)
                ),
            ),
            None => (row.value.clone(), String::new()),
        };
        lines.push(format!(
            "  {}{value}{action}",
            style(&format!("{:<LABEL$}", row.label), Style::Grey)
        ));
    }
    for note in notes {
        lines.push(format!("  {} {note}", style("!", Style::Yellow)));
    }
    if let Some(hint) = hint {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(style(hint, Style::Grey));
    }
    lines.join("\n")
}

/// Print a view on stdout.
pub fn print(title: Option<&str>, rows: &[Row], notes: &[String], hint: Option<&str>) {
    let text = render(title, rows, notes, hint);
    if !text.is_empty() {
        cli::out(&text);
    }
}

/// Green while a window has room, yellow from 60%, red from 85%: the same thresholds as the editor's bars.
#[must_use]
pub const fn severity(pct: f64) -> Style {
    match level(pct) {
        2 => Style::Red,
        1 => Style::Yellow,
        _ => Style::Green,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_line_up_after_the_widest_value() {
        let rows = [
            Row::new("router", "on · balanced", Some("cdeck router off")),
            Row::new("sync", "off", Some("cdeck sync on")),
            Row::new("pinned", "/x → work", None),
        ];
        let text = render_with(
            &UNICODE,
            Some("Title"),
            &rows,
            &["careful".into()],
            Some("next: x"),
        );
        assert_eq!(
            text,
            "Title\n  router   on · balanced   → cdeck router off\n  sync     off             → cdeck sync on\n  pinned   /x → work\n  ! careful\n\nnext: x"
        );
    }

    #[test]
    fn nothing_to_say_renders_nothing() {
        assert_eq!(render_with(&UNICODE, None, &[], &[], None), "");
    }

    #[test]
    fn severity_follows_the_editors_bars() {
        assert!(matches!(severity(10.0), Style::Green));
        assert!(matches!(severity(60.0), Style::Yellow));
        assert!(matches!(severity(85.0), Style::Red));
    }

    #[test]
    fn a_pipe_is_as_wide_as_the_environment_says_or_eighty() {
        // The test harness's stdout is a pipe, so the environment decides.
        assert_eq!(columns(&Env::default()), 80);
        assert_eq!(columns(&Env::from_pairs([("COLUMNS", "120")])), 120);
        assert_eq!(
            columns(&Env::from_pairs([("COLUMNS", "120"), ("CLI_WIDTH", "44")])),
            44,
            "CLI_WIDTH, the screens' own knob, wins over COLUMNS"
        );
        assert_eq!(columns(&Env::from_pairs([("COLUMNS", "wide")])), 80);
        assert_eq!(columns(&Env::from_pairs([("COLUMNS", "0")])), 80);
    }

    #[test]
    fn a_gauges_fill_and_a_rows_marks_follow_the_marks() {
        assert_eq!(ASCII.filled_at(10.0), '=');
        assert_eq!(ASCII.filled_at(60.0), '*');
        assert_eq!(ASCII.filled_at(85.0), '#');
        assert_eq!(UNICODE.filled_at(95.0), '█');
        assert!(matches!(severity(59.9), Style::Green));
        assert!(matches!(severity(60.0), Style::Yellow));
        assert!(matches!(severity(85.0), Style::Red));
        let rows = [Row::new("router", "on", Some("cdeck router off"))];
        let text = render_with(&ASCII, None, &rows, &[], None);
        assert_eq!(text, "  router   on   -> cdeck router off");
    }
}
