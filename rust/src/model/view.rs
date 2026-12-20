//! The look of zclaude's status views (Node's ui/panel.js): a bold title, label
//! and value rows in two aligned columns each with the one command that
//! changes it in grey at its end, notes in yellow, a grey hint.

use crate::model::cli::{self, Stream, Style};

/// Wide enough for the longest label any view uses ("helpers", "sessions").
const LABEL: usize = 9;

/// Text for stdout, coloured only when stdout is a terminal.
#[must_use]
pub fn style(text: &str, how: Style) -> String {
    cli::paint(text, how, Stream::Stdout)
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
fn visible_len(text: &str) -> usize {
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

/// A view as lines joined with newlines; empty when it has nothing to say.
#[must_use]
pub fn render(title: Option<&str>, rows: &[Row], notes: &[String], hint: Option<&str>) -> String {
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
                format!("   {}", style(&format!("→ {action}"), Style::Grey)),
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
pub fn severity(pct: f64) -> Style {
    if pct >= 85.0 {
        Style::Red
    } else if pct >= 60.0 {
        Style::Yellow
    } else {
        Style::Green
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_line_up_after_the_widest_value() {
        let rows = [
            Row::new("router", "on · balanced", Some("zclaude router off")),
            Row::new("sync", "off", Some("zclaude sync on")),
            Row::new("pinned", "/x → work", None),
        ];
        let text = render(Some("Title"), &rows, &["careful".into()], Some("next: x"));
        assert_eq!(
            text,
            "Title\n  router   on · balanced   → zclaude router off\n  sync     off             → zclaude sync on\n  pinned   /x → work\n  ! careful\n\nnext: x"
        );
    }

    #[test]
    fn nothing_to_say_renders_nothing() {
        assert_eq!(render(None, &[], &[], None), "");
    }

    #[test]
    fn severity_follows_the_editors_bars() {
        assert!(matches!(severity(10.0), Style::Green));
        assert!(matches!(severity(60.0), Style::Yellow));
        assert!(matches!(severity(85.0), Style::Red));
    }
}
