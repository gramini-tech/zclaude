//! How the machines stand below each other: the names in a column, and beside each what is said of it.

use crate::model::cli::Style;
use crate::model::view::{Marks, style};
use crate::ui::ansi::width as cells;

/// How the lines are laid out: how wide the names are, and the whole.
#[derive(Clone, Copy)]
pub(super) struct Wide {
    pub label: usize,
    pub line: usize,
}

/// `says` with commas between, in rows of at most `width`, none of them cut in two.
fn rows(says: &[String], width: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for (n, one) in says.iter().enumerate() {
        let one = format!("{one}{}", if n + 1 < says.len() { "," } else { "" });
        match rows.last_mut() {
            Some(row) if cells(row) + 1 + cells(&one) <= width => {
                row.push(' ');
                row.push_str(&one);
            }
            _ => rows.push(one),
        }
    }
    rows
}

/// The name behind its mark, and beside it what is said of it.
pub(super) fn laid(label: &str, is_up: bool, says: &[String], wide: Wide, marks: &Marks) -> String {
    let (dot, colour) = if is_up {
        (marks.dots.0, Style::Green)
    } else {
        (marks.dots.1, Style::Grey)
    };
    let indent = wide.label + 4;
    let rows = rows(says, wide.line.saturating_sub(indent));
    let rows: Vec<String> = rows.iter().map(|row| style(row, Style::Grey)).collect();
    let rows = rows.join(&format!("\n{:indent$}", ""));
    let dot = style(&dot.to_string(), colour);
    format!("{dot} {label:<0$}  {rows}", wide.label)
}
