//! A long list from which one is picked: typed words narrow it, the arrow keys move in it, and Enter
//! takes what is marked. A row that cannot be taken says why.

use std::time::Instant;

use super::keys::{Keypress, Line, Name};
use super::prompt::{Frame, View};
use super::theme::Theme;

/// How many rows stand there at once.
const SHOWN: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    /// What the line says that stays once it was picked.
    pub short: String,
    /// Why it cannot be taken.
    pub locked: Option<String>,
}

pub struct Pick {
    message: String,
    rows: Vec<Row>,
    /// Which rows have all the typed words.
    found: Vec<usize>,
    typed: String,
    at: usize,
    why: Option<String>,
    taken: Option<usize>,
    is_left: bool,
    changed: bool,
}

impl Pick {
    #[must_use]
    pub fn new(message: impl Into<String>, rows: Vec<Row>) -> Self {
        Self {
            message: message.into(),
            found: (0..rows.len()).collect(),
            rows,
            typed: String::new(),
            at: 0,
            why: None,
            taken: None,
            is_left: false,
            changed: true,
        }
    }

    fn narrow(&mut self, typed: &str) {
        typed.clone_into(&mut self.typed);
        let typed = typed.to_lowercase();
        let has = |row: &Row| {
            let text = row.text.to_lowercase();
            typed.split_whitespace().all(|word| text.contains(word))
        };
        let rows = self.rows.iter().enumerate();
        self.found = rows.filter_map(|(n, row)| has(row).then_some(n)).collect();
        self.at = 0;
    }

    fn marked(&self) -> Option<(usize, &Row)> {
        let n = *self.found.get(self.at)?;
        Some((n, self.rows.get(n)?))
    }

    fn take(&mut self) {
        let marked = self.marked().map(|(n, row)| (n, row.locked.clone()));
        match marked {
            Some((n, None)) => self.taken = Some(n),
            Some((_, why)) => self.why = why,
            None => {}
        }
    }

    fn page(&self, theme: Theme, columns: usize) -> Vec<String> {
        let first = self.at.saturating_sub(SHOWN - 1);
        let page = self.found.iter().enumerate().skip(first).take(SHOWN);
        let line = |(n, row): (usize, &Row)| {
            let mark = if n == self.at { "❯" } else { " " };
            let line: String = format!("{mark} {}", row.text);
            let line: String = line.chars().take(columns.saturating_sub(1)).collect();
            match &row.locked {
                _ if n == self.at => theme.highlight(&line),
                Some(_) => theme.help(&line),
                None => line,
            }
        };
        page.filter_map(|(n, row)| Some(line((n, self.rows.get(*row)?))))
            .collect()
    }

    fn under(&self, theme: Theme, columns: usize) -> String {
        let mut lines = self.page(theme, columns);
        if lines.is_empty() {
            lines.push(theme.help("  Nothing is like that."));
        }
        let left = self.found.len().saturating_sub(lines.len());
        if left > 0 {
            lines.push(theme.help(&format!("  and {left} more")));
        }
        lines.extend(self.why.as_deref().map(|why| theme.error(why)));
        let keys = [
            ("type", "narrow"),
            ("↑↓", "move"),
            ("⏎", "open"),
            ("esc", "leave"),
        ];
        lines.push(theme.keys_help_tip(&keys));
        lines.join("\n")
    }
}

impl View for Pick {
    /// `None`: it was left without one.
    type Answer = Option<usize>;

    fn key(&mut self, key: &Keypress, rl: &mut Line, _now: Instant) {
        self.changed = true;
        self.why = None;
        let last = self.found.len().saturating_sub(1);
        match key.key.name {
            name if name.is_enter() => {
                // The line editor takes its text away with Enter.
                let _ = rl.insert(&self.typed);
                self.take();
            }
            Name::Escape => self.is_left = true,
            Name::Up => self.at = self.at.saturating_sub(1),
            Name::Down => self.at = (self.at + 1).min(last),
            _ if rl.line != self.typed => self.narrow(&rl.line.clone()),
            _ => {}
        }
    }

    fn frame(&mut self, _rl: &mut Line, theme: &Theme, columns: usize) -> Frame {
        let message = theme.message(&self.message);
        if let Some(row) = self.taken.and_then(|n| self.rows.get(n)) {
            let answer = theme.answer(&row.short);
            return Frame::content(format!("{} {message} {answer}", theme.prefix_done()));
        }
        Frame {
            content: format!("{} {message} {}", theme.prefix_idle(), self.typed),
            bottom: self.under(*theme, columns),
        }
    }

    fn answer(&self) -> Option<Self::Answer> {
        let is_over = self.is_left || self.taken.is_some();
        is_over.then_some(self.taken)
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::prompt::{Interrupted, Io, run};

    fn picked(keys: &[&str]) -> (Result<Option<usize>, Interrupted>, String) {
        let row = |text: &str, locked: Option<&str>| Row {
            text: text.into(),
            short: text.into(),
            locked: locked.map(str::to_owned),
        };
        let rows = vec![
            row("Read dates  shop  den", None),
            row("Count words  shop  lab", Some("lab is off.")),
            row("Count days  notes  den", None),
        ];
        let mut keys = keys.iter().map(|key| (*key).to_owned());
        let mut read = |_| Some(keys.next().unwrap_or_default());
        let mut out = Vec::new();
        let mut io = Io {
            read: &mut read,
            out: &mut out,
            columns: 60,
            line_columns: Some(60),
            theme: Theme::plain(),
        };
        let picked = run(&mut Pick::new("Which?", rows), &mut io);
        (picked, String::from_utf8(out).unwrap())
    }

    #[test]
    fn typed_words_narrow_it_and_what_is_locked_says_why() {
        let (taken, drawn) = picked(&["count", " den", "\r"]);
        assert_eq!(taken, Ok(Some(2)));
        assert!(drawn.contains("❯ Count words"), "{drawn}");
        let (taken, drawn) = picked(&["count", "\r", "\u{1b}[B", "\r"]);
        assert_eq!(taken, Ok(Some(2)), "{drawn}");
        assert!(drawn.contains("lab is off."), "{drawn}");
        let (taken, drawn) = picked(&["nowhere", "\r"]);
        assert_eq!(taken, Err(Interrupted));
        assert!(drawn.contains("Nothing is like that."), "{drawn}");
    }
}
