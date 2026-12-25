//! A session's blocks as terminal lines. What a block is comes from `session::block`; how it
//! looks on this screen is decided here and nowhere else.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::Value;

use super::ansi::width;
use super::markdown::{self, BOLD, DIM, Span, chop, clean, inked, row, wrap};
use super::theme::{Ink, Theme};
use crate::model::view::{self, Marks};
use crate::session::block::{Better, Block, Cell, Column, Step, StepState, Unit};

/// What a line is drawn for: the colours, the marks and the width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub theme: Theme,
    /// ASCII marks only, as the status views use them without colour.
    pub ascii: bool,
    pub width: usize,
}

/// The narrowest width anything is laid out for.
const NARROWEST: usize = 20;

impl Look {
    /// Colour brings the usual marks, none brings ASCII, as `model::view::Marks` does.
    #[must_use]
    pub fn new(theme: Theme, columns: usize) -> Self {
        Self {
            theme,
            ascii: !theme.colour,
            width: columns.max(NARROWEST),
        }
    }

    #[must_use]
    pub const fn mark(self, unicode: &'static str, ascii: &'static str) -> &'static str {
        if self.ascii { ascii } else { unicode }
    }

    #[must_use]
    pub const fn marks(self) -> Marks {
        if self.ascii {
            view::ASCII
        } else {
            view::UNICODE
        }
    }

    /// The same look, `cells` narrower: for what stands indented.
    #[must_use]
    pub fn indented(self, cells: usize) -> Self {
        Self {
            width: self.width.saturating_sub(cells).max(8),
            ..self
        }
    }
}

/// The first `max` lines, and how many are left out.
#[must_use]
pub fn folded(mut lines: Vec<String>, max: usize, look: Look) -> Vec<String> {
    if lines.len() > max + 1 {
        let left = lines.len() - max;
        lines.truncate(max);
        let note = format!("{} {left} more", look.mark("…", "..."));
        lines.push(row(look, &[Span::dim(note)]));
    }
    lines
}

/// Lines `cells` to the right. An empty line stays empty.
#[must_use]
pub fn indent(lines: Vec<String>, cells: usize) -> Vec<String> {
    let pad = " ".repeat(cells);
    lines
        .into_iter()
        .map(|line| {
            if line.is_empty() {
                line
            } else {
                format!("{pad}{line}")
            }
        })
        .collect()
}

/// The first words of what a tool was given: what a call is about, in one line. Paths in the
/// session's own folder are named from there.
#[must_use]
pub fn summary(input: &Value, folder: &Path) -> String {
    let said = [
        "run",
        "command",
        "path",
        "file_path",
        "pattern",
        "url",
        "query",
        "fetch",
        "search",
        "outcome",
        "question",
        "description",
    ]
    .iter()
    .find_map(|key| input.get(key).and_then(Value::as_str))
    .map(str::to_owned)
    .or_else(|| several(input))
    .unwrap_or_else(|| match input {
        Value::Null => String::new(),
        other => other.to_string(),
    });
    let line = said.lines().next().unwrap_or_default();
    let line = from_here(line, &folder.to_string_lossy());
    line.chars().take(100).collect()
}

/// `line` without the way to `folder` in front of what lies in it.
fn from_here(line: &str, folder: &str) -> String {
    if folder.len() < 2 {
        return line.to_owned();
    }
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once(folder) {
        out.push_str(before);
        match after.chars().next() {
            Some('/' | '\\') => rest = after.get(1..).unwrap_or_default(),
            // Its own name, and not the start of a longer one.
            Some(next) if next.is_alphanumeric() || "-_.".contains(next) => {
                out.push_str(folder);
                rest = after;
            }
            _ => {
                out.push('.');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A call that does several things at once, by what each is about.
fn several(input: &Value) -> Option<String> {
    let all = match input.get("changes").and_then(Value::as_array) {
        Some(changes) => changes.clone(),
        None if input.get("ops").is_some() => crate::native::tools::look::operations(input),
        None => return None,
    };
    let about = |one: &Value| {
        // `{"read":{"path"}}` or `{"path"}`.
        let inner = one.as_object().and_then(|o| o.values().next());
        ["path", "pattern"].iter().find_map(|key| {
            let word = one.get(key).or_else(|| inner?.get(key))?;
            word.as_str().map(str::to_owned)
        })
    };
    let named: Vec<String> = all.iter().filter_map(about).collect();
    let mut out = named.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if named.len() > 3 {
        let _ = write!(out, " and {} more", named.len() - 3);
    }
    (!out.is_empty()).then_some(out)
}

fn code(text: &str, lang: Option<&str>, look: Look) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(lang) = lang.filter(|l| !l.is_empty()) {
        let label = format!("{} {lang}", look.mark("──", "--"));
        out.push(row(look, &[Span::dim(label)]));
    }
    let text = clean(text);
    for line in text.strip_suffix('\n').unwrap_or(&text).split('\n') {
        for piece in chop(line, look.width) {
            out.push(piece.trim_end().to_owned());
        }
    }
    out
}

fn cell_words(cell: &Cell, column: Option<&Column>) -> String {
    match cell {
        Cell::Number(n) => column
            .and_then(|c| c.unit.as_ref())
            .unwrap_or(&Unit::Count)
            .say(*n),
        Cell::Words(words) => words.clone(),
        Cell::Link { text, .. } => text.clone(),
        Cell::Empty(()) => String::new(),
    }
}

/// How many cells a gauge takes.
const GAUGE: usize = 10;

/// `label ████░░ 41%`, coloured by which way is good.
fn measure(block: &Block, look: Look) -> Vec<String> {
    let Block::Measure {
        label,
        value,
        unit,
        of,
        marks,
        good,
    } = block
    else {
        return Vec::new();
    };
    let whole = of.or_else(|| (*unit == Unit::Percent).then_some(100.0));
    let Some(whole) = whole.filter(|w| *w > 0.0) else {
        return wrap(look, &[Span::plain(block.say())], "", "  ");
    };
    let pct = (value / whole * 100.0).clamp(0.0, 100.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let full = ((pct / 10.0).round() as usize).min(GAUGE);
    let marked = look.marks();
    let bar = marked.filled_at(pct).to_string().repeat(full);
    let rest = marked.empty.to_string().repeat(GAUGE - full);
    let ink = match good {
        Better::Neither => None,
        Better::Low => Some(view::severity(pct)),
        Better::High => Some(view::severity(100.0 - pct)),
    };
    let bar = match ink {
        Some(style) => look.theme.styled(&bar, style),
        None => bar,
    };
    let mut said = unit.say(*value);
    if *unit != Unit::Percent {
        said = format!("{said} of {}", unit.say(whole));
    }
    for mark in marks {
        said = format!("{said}, {} at {}", mark.label, unit.say(mark.at));
    }
    let line = format!("{} ", clean(label));
    let after = format!("{rest} {}", clean(&said));
    // The gauge carries its own colour, so the width is checked here and not by `row`.
    if width(&line) + full + width(&after) <= look.width {
        vec![format!("{line}{bar}{after}")]
    } else {
        wrap(look, &[Span::plain(block.say())], "", "  ")
    }
}

/// The newest points as a line of bars.
fn series(block: &Block, look: Look) -> Vec<String> {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let Block::Series {
        label,
        unit,
        points,
    } = block
    else {
        return Vec::new();
    };
    let Some((_, last)) = points.last().filter(|_| !look.ascii) else {
        return wrap(look, &[Span::plain(block.say())], "", "  ");
    };
    let values: Vec<f64> = points.iter().map(|(_, v)| *v).collect();
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let room = look.width.saturating_sub(width(label) + 14).clamp(8, 40);
    let bars: String = values
        .iter()
        .skip(values.len().saturating_sub(room))
        .map(|v| {
            let part = if high > low {
                (v - low) / (high - low)
            } else {
                0.0
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let at = (part * 7.0).round() as usize;
            BARS.get(at.min(7)).copied().unwrap_or('▁')
        })
        .collect();
    vec![row(
        look,
        &[
            Span::plain(format!("{label} {bars} ")),
            Span::dim(format!("now {}", unit.say(*last))),
        ],
    )]
}

fn steps(steps: &[Step], look: Look) -> Vec<String> {
    steps
        .iter()
        .flat_map(|step| {
            let (mark, face) = match step.state {
                StepState::Waiting => (look.mark("○ ", "[ ] "), DIM),
                StepState::Running => (look.mark("● ", "[>] "), inked(Ink::Yellow)),
                StepState::Done => (look.mark("✔ ", "[x] "), inked(Ink::Green)),
                StepState::Failed => (look.mark("✘ ", "[!] "), inked(Ink::Red)),
                StepState::Dropped => (look.mark("– ", "[-] "), DIM),
            };
            let pad = " ".repeat(width(mark));
            let mut spans = vec![Span::new(mark, face), Span::plain(&step.label)];
            if step.state == StepState::Dropped {
                spans.push(Span::dim(" (dropped)"));
            }
            wrap(look, &spans, "", &pad)
        })
        .collect()
}

/// A block as lines, each no wider than the look.
#[must_use]
pub fn render(block: &Block, look: Look) -> Vec<String> {
    match block {
        Block::Text { text } => markdown::render(text, look),
        Block::Code { text, lang, at } => {
            let mut out: Vec<String> = at
                .iter()
                .map(|r| row(look, &[Span::dim(r.say())]))
                .collect();
            out.extend(code(text, lang.as_deref(), look));
            out
        }
        Block::Diff {
            file,
            before,
            after,
            added,
            removed,
        } => {
            let what = match (before, after) {
                (None, _) => "new file ",
                (_, None) => "deleted ",
                _ => "",
            };
            vec![row(
                look,
                &[
                    Span::new(file.say(), BOLD),
                    Span::plain(format!(" {what}")),
                    Span::new(format!("+{added}"), inked(Ink::Green)),
                    Span::plain(" "),
                    Span::new(format!("-{removed}"), inked(Ink::Red)),
                ],
            )]
        }
        Block::Table { columns, rows } => {
            let head: Vec<String> = columns.iter().map(|c| c.label.clone()).collect();
            let rows: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .enumerate()
                        .map(|(at, cell)| cell_words(cell, columns.get(at)))
                        .collect()
                })
                .collect();
            markdown::grid(look, &head, &rows)
        }
        Block::Measure { .. } => measure(block, look),
        Block::Series { .. } => series(block, look),
        Block::Steps { steps: all } => steps(all, look),
        Block::Output { .. } | Block::Image { .. } => {
            wrap(look, &[Span::dim(block.say())], "", "  ")
        }
        Block::Group {
            title,
            blocks,
            folded: shut,
        } => {
            if *shut {
                let note = format!(" ({} inside)", blocks.len());
                return vec![row(look, &[Span::new(title, BOLD), Span::dim(note)])];
            }
            let mut out = wrap(look, &[Span::new(title, BOLD)], "", "");
            out.extend(indent(render_all(blocks, look.indented(2)), 2));
            out
        }
        Block::Other(_) => wrap(look, &[Span::plain(block.say())], "", ""),
    }
}

/// Several blocks, one after the other.
#[must_use]
pub fn render_all(blocks: &[Block], look: Look) -> Vec<String> {
    blocks.iter().flat_map(|b| render(b, look)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::session::block::{Mark, Ref};
    use serde_json::json;

    /// The looks every surface test draws in: both widths, with colour, without, and ASCII
    /// with colour.
    pub(crate) fn looks() -> Vec<Look> {
        [60, 100]
            .into_iter()
            .flat_map(|columns| {
                let coloured = Look::new(Theme { colour: true }, columns);
                [
                    coloured,
                    Look::new(Theme::plain(), columns),
                    Look {
                        ascii: true,
                        ..coloured
                    },
                ]
            })
            .collect()
    }

    pub(crate) fn fits(lines: &[String], look: Look) {
        for line in lines {
            assert!(width(line) <= look.width, "{}: {line:?}", look.width);
            assert!(look.theme.colour || !line.contains('\u{1b}'), "{line:?}");
        }
    }

    fn every_kind() -> Vec<Block> {
        let long = format!("{} 日本語日本語日本語日本語日本語日本語", "w".repeat(180));
        let file = Ref::File {
            path: format!("src/{long}.rs"),
            line: Some(3),
        };
        vec![
            Block::text(format!("**bold** {long}")),
            Block::Code {
                text: format!("fn a() {{}}\n\t{long}\n"),
                lang: Some("rust".into()),
                at: Some(file.clone()),
            },
            Block::Diff {
                file,
                before: None,
                after: Some("ab".into()),
                added: 12,
                removed: 3,
            },
            Block::Table {
                columns: vec![
                    Column {
                        label: "size".into(),
                        unit: Some(Unit::Bytes),
                    },
                    Column {
                        label: long.clone(),
                        unit: None,
                    },
                ],
                rows: vec![vec![Cell::Number(2048.0), Cell::Words(long.clone())]],
            },
            Block::Measure {
                label: "week".into(),
                value: 41.0,
                unit: Unit::Percent,
                of: None,
                marks: vec![Mark {
                    at: 80.0,
                    label: "limit".into(),
                }],
                good: Better::Low,
            },
            Block::Measure {
                label: long.clone(),
                value: 4.0,
                unit: Unit::Count,
                of: None,
                marks: vec![],
                good: Better::Neither,
            },
            Block::Series {
                label: "cost".into(),
                unit: Unit::Usd,
                points: (0..90)
                    .map(|n| (n, f64::from(u32::try_from(n).unwrap())))
                    .collect(),
            },
            Block::Steps {
                steps: [
                    StepState::Waiting,
                    StepState::Running,
                    StepState::Done,
                    StepState::Failed,
                    StepState::Dropped,
                ]
                .into_iter()
                .map(|state| Step {
                    label: long.clone(),
                    state,
                })
                .collect(),
            },
            Block::Output {
                pile: "12".into(),
                from: 0,
                len: 4096,
                exit: Some(1),
            },
            Block::Image {
                pile: "ff".into(),
                alt: long.clone(),
            },
            Block::Group {
                title: long.clone(),
                blocks: vec![Block::text(long.clone())],
                folded: false,
            },
            Block::Group {
                title: "shut".into(),
                blocks: vec![Block::text("in")],
                folded: true,
            },
            serde_json::from_value(json!({"kind":"globe","say": long})).unwrap(),
        ]
    }

    #[test]
    fn every_kind_fits_in_every_look() {
        for look in looks() {
            for block in every_kind() {
                let lines = render(&block, look);
                assert!(!lines.is_empty(), "{block:?}");
                fits(&lines, look);
            }
        }
    }

    #[test]
    fn a_measure_is_a_gauge_and_a_diff_says_its_counts() {
        let plain = Look::new(Theme::plain(), 60);
        let all = every_kind();
        assert_eq!(
            render(&all[4], plain),
            ["week ====------ 41%, limit at 80%"]
        );
        assert!(
            render(&all[2], plain)[0].contains('~'),
            "a long path is cut"
        );
        assert_eq!(render(&all[11], plain), ["shut (1 inside)"]);
        assert_eq!(render(&all[8], plain), ["#12: 4 KB, exit 1"]);
    }

    #[test]
    fn a_fold_says_how_much_is_left_out() {
        let plain = Look::new(Theme::plain(), 60);
        let lines: Vec<String> = (0..10).map(|n| n.to_string()).collect();
        assert_eq!(folded(lines, 3, plain), ["0", "1", "2", "... 7 more"]);
    }

    #[test]
    fn a_call_is_summed_up_by_its_main_argument() {
        let here = Path::new("/w/site");
        assert_eq!(
            summary(&json!({"command":"cargo check\nmore"}), here),
            "cargo check"
        );
        assert_eq!(summary(&json!({"x":1}), here), r#"{"x":1}"#);
        let many = json!({"ops":[{"read":{"path":"a.rs"}},{"find":{"pattern":"fn x"}},
            {"list":{"path":"src"}},{"read":{"path":"b.rs"}}]});
        assert_eq!(summary(&many, here), "a.rs, fn x, src and 1 more");
        let edits = json!({"changes":[{"path":"a.rs","old":"x","new":"y"}]});
        assert_eq!(summary(&edits, here), "a.rs");
        assert_eq!(summary(&Value::Null, here), "");
        // What lies in its folder is named from there, and nothing else is changed.
        for (given, said) in [
            ("/w/site/src/a.rs", "src/a.rs"),
            ("/w/site", "."),
            ("ls /w/site && cat /w/site/b", "ls . && cat b"),
            ("/w/site-old/a.rs", "/w/site-old/a.rs"),
        ] {
            assert_eq!(summary(&json!({ "path": given }), here), said);
        }
    }
}
