//! The usage table for a terminal that can hold one (Node's usage/table.js): a
//! gauge and a number per window, dropping columns rather than wrapping when
//! the terminal is narrow.

use serde_json::Value;

use crate::ops::text::state_text;
use crate::ops::when::countdown;

const CELLS: usize = 10;
const CELLS_F: f64 = 10.0;
const FULL: char = '█';
const EMPTY: char = '░';
/// A gauge plus " 100%".
const COLUMN: usize = CELLS + 5;
/// The reset clock: "  4d 15h".
const CLOCK: usize = 8;
/// Just "100%", for a terminal too narrow to draw in.
const NUMBER: usize = 4;
/// Past this a name is cut: the numbers are what the table is for.
const MAX_NAME: usize = 20;
/// Never cut below this, or the rows stop being distinguishable.
const MIN_NAME: usize = 8;
/// A reading that says nothing is spelled out, where a blank cell reads as a bug.
const NOTHING_READ: &str = "no usage";

/// How many sessions one account has, by state (Node's `countBy` entry).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub working: u64,
    pub idle: u64,
    pub unknown: u64,
    pub total: u64,
}

/// One table row: an account's name, its reading (none while loading) and its sessions.
pub struct Row<'a> {
    pub name: &'a str,
    pub usage: Option<&'a Value>,
    pub busy: Option<Counts>,
    /// Whether the reading is still being fetched, so an empty row says so.
    pub loading: bool,
}

pub struct Options<'a> {
    pub columns: usize,
    pub now: f64,
    pub heading: &'a str,
    /// Paints a gauge by its percentage; the gauge's width is measured before it runs.
    pub colour: &'a dyn Fn(&str, f64) -> String,
}

/// The laid-out table: a header, one string per row and the name column's width.
#[derive(Debug, PartialEq, Eq)]
pub struct Table {
    pub header: String,
    pub rows: Vec<String>,
    pub width: usize,
}

fn pad_start(text: &str, width: usize) -> String {
    format!(
        "{}{text}",
        " ".repeat(width.saturating_sub(text.chars().count()))
    )
}

fn pad_end(text: &str, width: usize) -> String {
    format!(
        "{text}{}",
        " ".repeat(width.saturating_sub(text.chars().count()))
    )
}

/// JavaScript's `Math.round`: halves go up.
fn round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn gauge(pct: f64) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    // Anything spent at all shows a cell: an empty bar beside "5%" reads as a rounding bug.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let filled = if clamped == 0.0 {
        0
    } else {
        (round(clamped / 100.0 * CELLS_F) as usize).max(1)
    };
    let filled = filled.min(CELLS);
    format!(
        "{}{}",
        FULL.to_string().repeat(filled),
        EMPTY.to_string().repeat(CELLS - filled)
    )
}

/// A column: a window's name in the usage JSON and its heading.
struct Column {
    key: String,
    label: String,
}

fn scoped(usage: Option<&Value>) -> impl Iterator<Item = &Value> {
    usage
        .and_then(|u| u.get("scoped"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn columns_for(rows: &[Row<'_>]) -> Vec<Column> {
    let mut models: Vec<String> = Vec::new();
    for row in rows {
        for scope in scoped(row.usage) {
            if let Some(name) = scope.get("name").and_then(Value::as_str)
                && !models.iter().any(|m| m == name)
            {
                models.push(name.to_owned());
            }
        }
    }
    let mut columns = vec![
        Column {
            key: "fiveHour".into(),
            label: "5 hours".into(),
        },
        Column {
            key: "weekly".into(),
            label: "week".into(),
        },
    ];
    columns.extend(models.into_iter().map(|name| Column {
        key: name.clone(),
        label: name,
    }));
    columns
}

/// A window's percentage and reset (epoch ms; the cache holds both numbers and ISO strings).
struct Window {
    pct: f64,
    resets_at: Option<f64>,
}

fn window_of(usage: Option<&Value>, key: &str) -> Option<Window> {
    let window = match key {
        "fiveHour" | "weekly" => usage?.get(key),
        name => scoped(usage).find(|s| s.get("name").and_then(Value::as_str) == Some(name)),
    }?;
    let resets_at = match window.get("resetsAt") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(iso)) => crate::model::usage::iso_ms(iso),
        _ => None,
    };
    Some(Window {
        pct: window.get("pct").and_then(Value::as_f64)?,
        resets_at,
    })
}

#[derive(Clone, Copy)]
struct Keep {
    models: usize,
    sessions: bool,
    clocks: bool,
    bars: bool,
    name: usize,
}

fn cell_width(timed: bool, bars: bool) -> usize {
    (if bars { COLUMN } else { NUMBER }) + if timed { CLOCK } else { 0 }
}

impl Keep {
    fn cost(self) -> usize {
        self.name
            + 2
            + (cell_width(self.clocks, self.bars) + 2) * 2
            + (cell_width(false, self.bars) + 2) * self.models
            + if self.sessions { 10 } else { 0 }
    }

    /// What gets given up, in order, and only as far as it has to: the sessions
    /// count, the per-model windows, the two clocks, the gauges, then the name column.
    fn fitted(mut self, room: usize) -> Self {
        if self.cost() > room {
            self.sessions = false;
        }
        while self.cost() > room && self.models > 0 {
            self.models -= 1;
        }
        if self.cost() > room {
            self.clocks = false;
        }
        if self.cost() > room {
            self.bars = false;
        }
        while self.cost() > room && self.name > MIN_NAME {
            self.name -= 1;
        }
        self
    }
}

fn cell(window: Option<&Window>, timed: bool, keep: Keep, options: &Options<'_>) -> String {
    let width = cell_width(timed, keep.bars);
    let Some(window) = window else {
        return pad_end(&pad_start("–", width.div_ceil(2)), width);
    };
    let pct = format!("{}%", pad_start(&format!("{}", round(window.pct)), 4));
    let shown = if keep.bars {
        format!("{}{pct}", (options.colour)(&gauge(window.pct), window.pct))
    } else {
        pad_start(pct.trim_start(), NUMBER)
    };
    if timed {
        let left = countdown(window.resets_at, options.now);
        format!("{shown}  {}", pad_end(&left, CLOCK - 2))
    } else {
        shown
    }
}

/// Pad to a width counted without colour codes.
fn pad_visible(text: &str, width: usize) -> String {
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
    format!("{text}{}", " ".repeat(width.saturating_sub(shown)))
}

/// A name in its column: padded, or cut with an ellipsis that says it was cut.
fn fit(name: &str, width: usize) -> String {
    if name.chars().count() > width {
        let cut: String = name.chars().take(width.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        pad_end(name, width)
    }
}

fn describe_busy(busy: Option<Counts>) -> String {
    match busy {
        Some(c) if c.total > 0 => format!(
            "{} {}",
            c.total,
            if c.working > 0 { "active" } else { "open" }
        ),
        _ => String::new(),
    }
}

/// Lay the table out, dropping the columns a narrow terminal has no room for.
#[must_use]
pub fn layout(rows: &[Row<'_>], options: &Options<'_>) -> Table {
    let names = columns_for(rows);
    let longest = rows
        .iter()
        .map(|r| r.name.chars().count())
        .max()
        .unwrap_or(0);
    let name_width = MAX_NAME.min(longest.max(7));
    // Two for the cursor the caller puts before every row, one so a full line never touches the edge.
    let room = options.columns.saturating_sub(3);
    let keep = Keep {
        models: names.len().saturating_sub(2),
        sessions: true,
        clocks: true,
        bars: true,
        name: name_width,
    }
    .fitted(room);
    let shown: Vec<&Column> = names.iter().take(2 + keep.models).collect();
    let timed_at = |index: usize| keep.clocks && index < 2;
    // A column is as wide as its contents or its heading, whichever needs more.
    let column_width = |index: usize| {
        let label = shown.get(index).map_or(0, |c| c.label.chars().count());
        cell_width(timed_at(index), keep.bars).max(label)
    };
    let mut head = vec![pad_end(options.heading, keep.name)];
    head.extend(
        shown
            .iter()
            .enumerate()
            .map(|(i, c)| pad_end(&c.label, column_width(i))),
    );
    if keep.sessions {
        head.push("sessions".to_owned());
    }
    let laid: Vec<String> = rows
        .iter()
        .map(|row| lay_row(row, &shown, keep, options, &timed_at, &column_width))
        .collect();
    Table {
        header: head.join("  ").trim_end().to_owned(),
        rows: laid,
        width: keep.name,
    }
}

fn lay_row(
    row: &Row<'_>,
    shown: &[&Column],
    keep: Keep,
    options: &Options<'_>,
    timed_at: &dyn Fn(usize) -> bool,
    column_width: &dyn Fn(usize) -> usize,
) -> String {
    let state_value = row
        .usage
        .and_then(|u| u.get("state"))
        .and_then(Value::as_str);
    let said = match state_value {
        Some("unknown") => Some(NOTHING_READ),
        Some(state) => state_text(state),
        None => None,
    };
    let width_at = |index: usize| cell_width(timed_at(index), keep.bars);
    let mut parts = vec![fit(row.name, keep.name)];
    if row.usage.is_none() {
        parts.extend((0..shown.len()).map(|i| {
            let width = column_width(i);
            if i == 0 && row.loading {
                pad_end("checking…", width)
            } else {
                " ".repeat(width)
            }
        }));
    } else if let Some(text) = said {
        parts.push(pad_end(text, width_at(0)));
        parts.extend((1..shown.len()).map(|i| " ".repeat(width_at(i))));
    } else {
        parts.extend(shown.iter().enumerate().map(|(i, column)| {
            let window = window_of(row.usage, &column.key);
            pad_visible(
                &cell(window.as_ref(), timed_at(i), keep, options),
                column_width(i),
            )
        }));
    }
    if keep.sessions {
        parts.push(describe_busy(row.busy));
    }
    parts.join("  ").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn plain(text: &str, _pct: f64) -> String {
        text.to_owned()
    }

    fn options(columns: usize) -> Options<'static> {
        Options {
            columns,
            now: 0.0,
            heading: "account",
            colour: &plain,
        }
    }

    #[test]
    fn a_gauge_shows_a_cell_for_anything_spent() {
        assert_eq!(gauge(0.0), "░░░░░░░░░░");
        assert_eq!(gauge(1.0), "█░░░░░░░░░");
        assert_eq!(gauge(50.0), "█████░░░░░");
        assert_eq!(gauge(100.0), "██████████");
        assert_eq!(gauge(140.0), "██████████");
    }

    #[test]
    fn a_wide_terminal_gets_both_windows_with_clocks_and_sessions() {
        let usage = json!({"state": "ok", "fiveHour": {"pct": 42.4, "resetsAt": 5_400_000}, "weekly": {"pct": 7, "resetsAt": null}, "scoped": []});
        let rows = [Row {
            name: "work",
            usage: Some(&usage),
            busy: Some(Counts {
                working: 1,
                total: 2,
                ..Counts::default()
            }),
            loading: false,
        }];
        let table = layout(&rows, &options(120));
        assert_eq!(
            table.header,
            "account  5 hours                  week                     sessions"
        );
        assert_eq!(
            table.rows,
            vec!["work     ████░░░░░░  42%  1h 30m  █░░░░░░░░░   7%          2 active"]
        );
    }

    #[test]
    fn a_narrow_terminal_drops_sessions_clocks_then_gauges_never_the_windows() {
        let usage = json!({"state": "ok", "fiveHour": {"pct": 90, "resetsAt": null}, "weekly": {"pct": 3, "resetsAt": null}});
        let rows = [Row {
            name: "work",
            usage: Some(&usage),
            busy: None,
            loading: false,
        }];
        let medium = layout(&rows, &options(70));
        assert_eq!(medium.header, "account  5 hours                  week");
        assert_eq!(
            medium.rows,
            vec!["work     █████████░  90%          █░░░░░░░░░   3%"]
        );
        let tiny = layout(&rows, &options(30));
        assert_eq!(tiny.header, "account  5 hours  week");
        assert_eq!(tiny.rows, vec!["work      90%       3%"]);
    }

    #[test]
    fn a_state_without_numbers_is_said_in_words() {
        let dead = json!({"state": "dead"});
        let unknown = json!({"state": "unknown"});
        let rows = [
            Row {
                name: "a",
                usage: Some(&dead),
                busy: None,
                loading: false,
            },
            Row {
                name: "b",
                usage: Some(&unknown),
                busy: None,
                loading: false,
            },
            Row {
                name: "c",
                usage: None,
                busy: None,
                loading: false,
            },
        ];
        let table = layout(&rows, &options(120));
        assert!(
            table
                .rows
                .first()
                .is_some_and(|r| r.contains("login expired"))
        );
        assert!(table.rows.get(1).is_some_and(|r| r.contains("no usage")));
        assert_eq!(table.rows.get(2).map(String::as_str), Some("c"));
    }

    #[test]
    fn a_long_name_is_cut_with_an_ellipsis() {
        assert_eq!(fit("a-name-that-is-far-too-long", 10), "a-name-th…");
        assert_eq!(fit("ab", 5), "ab   ");
    }
}
