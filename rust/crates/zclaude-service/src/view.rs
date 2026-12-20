//! The look of zclaude's status views (Node's ui/panel.js `printView`): a bold
//! title, label and value rows in two aligned columns with the one command that
//! changes a row in grey at its end, then notes and one grey hint.

use zclaude_core::cli::{self, Stream, Style, paint};

/// Wide enough for the longest label any view uses.
const LABEL: usize = 9;

pub struct Row {
    pub label: String,
    pub value: String,
    pub action: Option<String>,
}

impl Row {
    #[must_use]
    pub fn new(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_owned(),
            value: value.into(),
            action: None,
        }
    }

    #[must_use]
    pub fn action(mut self, command: &str) -> Self {
        self.action = Some(command.to_owned());
        self
    }
}

fn stdout(text: &str, style: Style) -> String {
    paint(text, style, Stream::Stdout)
}

/// Text without its colour codes, for measuring.
fn visible_len(text: &str) -> usize {
    let mut length = 0;
    let mut in_escape = false;
    for c in text.chars() {
        match (in_escape, c) {
            (false, '\u{1b}') => in_escape = true,
            (true, 'm') => in_escape = false,
            (false, _) => length += 1,
            (true, _) => {}
        }
    }
    length
}

/// The view as lines of text.
#[must_use]
pub fn render(
    title: Option<&str>,
    rows: &[Row],
    notes: &[String],
    hint: Option<&str>,
) -> Vec<String> {
    let value_width = rows
        .iter()
        .filter(|r| r.action.is_some())
        .map(|r| visible_len(&r.value))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<String> = title.map(|t| stdout(t, Style::Bold)).into_iter().collect();
    for row in rows {
        let pad = if row.action.is_some() {
            " ".repeat(value_width - visible_len(&row.value))
        } else {
            String::new()
        };
        let action = row.action.as_ref().map_or(String::new(), |a| {
            format!("   {}", stdout(&format!("→ {a}"), Style::Grey))
        });
        lines.push(format!(
            "  {}{}{pad}{action}",
            stdout(&format!("{:<LABEL$}", row.label), Style::Grey),
            row.value
        ));
    }
    for note in notes {
        lines.push(format!("  {} {note}", stdout("!", Style::Yellow)));
    }
    if let Some(hint) = hint {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(stdout(hint, Style::Grey));
    }
    lines
}

pub fn print(title: Option<&str>, rows: &[Row], notes: &[String], hint: Option<&str>) {
    let lines = render(title, rows, notes, hint);
    if !lines.is_empty() {
        cli::out(&lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_actions_after_the_widest_value() {
        // Painting is off when stdout is not a terminal, as under a test run.
        let rows = [
            Row::new("mode", "sticky").action("zclaude router off"),
            Row::new("process", "pid 4 on a long line").action("zclaude router status"),
            Row::new("plain", "no action"),
        ];
        let lines = render(
            Some("Router on"),
            &rows,
            &["careful".into()],
            Some("a hint"),
        );
        assert_eq!(
            lines[1],
            "  mode     sticky                 → zclaude router off"
        );
        assert_eq!(
            lines[2],
            "  process  pid 4 on a long line   → zclaude router status"
        );
        assert_eq!(lines[3], "  plain    no action");
        assert_eq!(lines[4], "  ! careful");
        assert_eq!(&lines[5..], ["", "a hint"]);
        assert_eq!(visible_len("\u{1b}[31mred\u{1b}[0m"), 3);
    }
}
