//! What a session shows, as typed data. Whoever makes a block does not know how it will be
//! drawn: a terminal, a page, an editor and a screen reader each draw it their own way, and the
//! plain words ([`Block::say`]) are derived here, so words and data cannot disagree.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::ids::{AskId, PileId, SessionId};

/// Something from a newer version, kept whole so that it can be passed on.
pub type Unknown = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    /// Markdown.
    Text {
        text: String,
    },
    Code {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lang: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Ref>,
    },
    /// A file's change; the two versions are piles, `None` for a file made or deleted.
    Diff {
        file: Ref,
        before: Option<PileId>,
        after: Option<PileId>,
        added: u32,
        removed: u32,
    },
    Table {
        columns: Vec<Column>,
        rows: Vec<Vec<Cell>>,
    },
    /// One number: a gauge, a meter, a progress bar or a count, whichever the surface can draw.
    Measure {
        label: String,
        value: f64,
        unit: Unit,
        /// What the value is a part of; `None` for a plain count.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        marks: Vec<Mark>,
        #[serde(default)]
        good: Better,
    },
    /// Numbers over time, as (milliseconds since 1970, value).
    Series {
        label: String,
        unit: Unit,
        points: Vec<(u64, f64)>,
    },
    Steps {
        steps: Vec<Step>,
    },
    /// What a command printed: a range of its pile, and the exit code once it ended.
    Output {
        pile: PileId,
        from: u64,
        len: u64,
        exit: Option<i32>,
    },
    Image {
        pile: PileId,
        alt: String,
    },
    /// A file for the person, as it was when it was given to them.
    File {
        file: Ref,
        pile: PileId,
        len: u64,
    },
    Group {
        title: String,
        blocks: Vec<Block>,
        #[serde(default)]
        folded: bool,
    },
    /// Sent by a newer version: shown by its `say` field and passed on unchanged.
    #[serde(untagged)]
    Other(Unknown),
}

/// Something that can be opened: a surface makes it a link, on whichever machine it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "snake_case")]
pub enum Ref {
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
    Commit {
        hash: String,
    },
    Session {
        session: SessionId,
    },
    Event {
        session: SessionId,
        seq: u64,
    },
    Pile {
        pile: PileId,
    },
    Ask {
        ask: AskId,
    },
    Url {
        url: String,
    },
    #[serde(untagged)]
    Other(Unknown),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
}

/// A table's value: a number is read with its column's unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Number(f64),
    Words(String),
    Link { text: String, link: Ref },
    Empty(()),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Count,
    Percent,
    Bytes,
    Tokens,
    Ms,
    Usd,
    /// Any other, as written after the number.
    #[serde(untagged)]
    Named(String),
}

/// A point worth seeing on a measure, such as a limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub at: f64,
    pub label: String,
}

/// Which way is good, so a surface can colour a value without knowing what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Better {
    High,
    Low,
    #[default]
    Neither,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    pub state: StepState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    Running,
    Done,
    Failed,
    Dropped,
}

impl StepState {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Dropped => "dropped",
        }
    }
}

impl Unit {
    /// A value with its unit, as a person reads it.
    #[must_use]
    pub fn say(&self, value: f64) -> String {
        match self {
            Self::Count => plain(value),
            Self::Percent => format!("{}%", plain(value)),
            Self::Bytes => scaled(value, 1024.0, &[" B", " KB", " MB", " GB", " TB"]),
            Self::Tokens => format!("{} tokens", scaled(value, 1000.0, &["", "k", "M", "G"])),
            Self::Ms => duration(value),
            Self::Usd => format!("${value:.2}"),
            Self::Named(name) => format!("{} {name}", plain(value)),
        }
    }
}

/// Without a fraction when there is none, else with one digit of it.
fn plain(value: f64) -> String {
    if value.fract().abs() < 0.05 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn scaled(mut value: f64, by: f64, names: &[&str]) -> String {
    let mut names = names.iter().peekable();
    while let Some(name) = names.next() {
        if value.abs() < by || names.peek().is_none() {
            return format!("{}{name}", plain(value));
        }
        value /= by;
    }
    plain(value)
}

fn duration(ms: f64) -> String {
    let seconds = ms / 1000.0;
    if seconds < 1.0 {
        format!("{ms:.0} ms")
    } else if seconds < 60.0 {
        format!("{} s", plain(seconds))
    } else if seconds < 3600.0 {
        format!("{:.0} m {:.0} s", (seconds / 60.0).floor(), seconds % 60.0)
    } else {
        format!(
            "{:.0} h {:.0} m",
            (seconds / 3600.0).floor(),
            (seconds % 3600.0 / 60.0).floor()
        )
    }
}

impl Block {
    /// The piles that it shows, also those of what is in it.
    #[must_use]
    pub fn piles(&self) -> Vec<&PileId> {
        match self {
            Self::Output { pile, .. } | Self::Image { pile, .. } | Self::File { pile, .. } => {
                vec![pile]
            }
            Self::Diff { before, after, .. } => before.iter().chain(after).collect(),
            Self::Group { blocks, .. } => blocks.iter().flat_map(Self::piles).collect(),
            _ => Vec::new(),
        }
    }
}

impl Ref {
    #[must_use]
    pub fn say(&self) -> String {
        match self {
            Self::File { path, line: None } => path.clone(),
            Self::File {
                path,
                line: Some(line),
            } => format!("{path}:{line}"),
            Self::Commit { hash } => hash.chars().take(9).collect(),
            Self::Session { session } => format!("session {session}"),
            Self::Event { session, seq } => format!("session {session}, event {seq}"),
            Self::Pile { pile } => format!("#{pile}"),
            Self::Ask { ask } => format!("ask {ask}"),
            Self::Url { url } => url.clone(),
            Self::Other(unknown) => said_by(unknown),
        }
    }
}

/// The words a newer version sends beside a kind this one does not know.
fn said_by(unknown: &Unknown) -> String {
    let field = |name: &str| unknown.get(name).and_then(Value::as_str);
    field("say").map_or_else(
        || {
            format!(
                "(something this version cannot show: {})",
                field("kind").or_else(|| field("to")).unwrap_or("unnamed")
            )
        },
        str::to_owned,
    )
}

impl Block {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// The block in plain words: a terminal without colour, a screen reader, a copy, the model.
    #[must_use]
    pub fn say(&self) -> String {
        match self {
            Self::Text { text } => text.clone(),
            Self::Code { text, lang, at } => {
                let at = at.as_ref().map_or_else(String::new, |r| r.say() + "\n");
                format!("{at}```{}\n{text}\n```", lang.as_deref().unwrap_or(""))
            }
            Self::Diff {
                file,
                before,
                after,
                added,
                removed,
            } => {
                let what = match (before, after) {
                    (None, _) => "new file, ",
                    (_, None) => "deleted, ",
                    _ => "",
                };
                format!("{}: {what}+{added} -{removed}", file.say())
            }
            Self::Table { columns, rows } => say_table(columns, rows),
            Self::Measure {
                label,
                value,
                unit,
                of,
                marks,
                ..
            } => {
                let mut out = format!("{label}: {}", unit.say(*value));
                if let Some(of) = of.filter(|_| *unit != Unit::Percent) {
                    let _ = write!(out, " of {}", unit.say(of));
                }
                for mark in marks {
                    let _ = write!(out, ", {} at {}", mark.label, unit.say(mark.at));
                }
                out
            }
            Self::Series {
                label,
                unit,
                points,
            } => {
                let values = || points.iter().map(|(_, v)| *v);
                match points.last() {
                    None => format!("{label}: no values"),
                    Some((_, last)) => format!(
                        "{label}: now {}, lowest {}, highest {} over {} points",
                        unit.say(*last),
                        unit.say(values().fold(f64::INFINITY, f64::min)),
                        unit.say(values().fold(f64::NEG_INFINITY, f64::max)),
                        points.len()
                    ),
                }
            }
            Self::Steps { steps } => steps
                .iter()
                .map(|s| format!("- {} ({})", s.label, s.state.word()))
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Output {
                pile, len, exit, ..
            } => {
                let end =
                    exit.map_or_else(|| " so far".to_owned(), |code| format!(", exit {code}"));
                format!("#{pile}: {}{end}", size(*len))
            }
            Self::Image { alt, pile } => format!("image #{pile}: {alt}"),
            Self::File { file, len, .. } => format!("file {} ({})", file.say(), size(*len)),
            Self::Group { title, blocks, .. } => say_group(title, blocks),
            Self::Other(unknown) => said_by(unknown),
        }
    }
}

/// Several blocks in plain words, one after the other.
#[must_use]
pub fn say_all(blocks: &[Block]) -> String {
    blocks.iter().map(Block::say).collect::<Vec<_>>().join("\n")
}

#[allow(clippy::cast_precision_loss)] // shown with one digit
#[must_use]
pub fn size(len: u64) -> String {
    Unit::Bytes.say(len as f64)
}

fn say_group(title: &str, blocks: &[Block]) -> String {
    let inner = Some(say_all(blocks)).filter(|inner| !inner.is_empty());
    inner.map_or_else(|| title.to_owned(), |inner| format!("{title}\n{inner}"))
}

fn say_table(columns: &[Column], rows: &[Vec<Cell>]) -> String {
    let mut lines = vec![
        columns
            .iter()
            .map(|c| c.label.clone())
            .collect::<Vec<_>>()
            .join(" | "),
    ];
    lines.extend(rows.iter().map(|row| {
        row.iter()
            .enumerate()
            .map(|(at, cell)| match cell {
                Cell::Number(n) => columns
                    .get(at)
                    .and_then(|c| c.unit.as_ref())
                    .map_or_else(|| plain(*n), |unit| unit.say(*n)),
                Cell::Words(words) => words.clone(),
                Cell::Link { text, .. } => text.clone(),
                Cell::Empty(()) => String::new(),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_measure_is_a_number_in_json_and_a_sentence_in_words() {
        let block = Block::Measure {
            label: "week".into(),
            value: 41.0,
            unit: Unit::Percent,
            of: Some(100.0),
            marks: vec![],
            good: Better::Low,
        };
        assert_eq!(
            serde_json::to_value(&block).unwrap(),
            json!({"kind":"measure","label":"week","value":41.0,"unit":"percent","of":100.0,"good":"low"})
        );
        assert_eq!(block.say(), "week: 41%");
    }

    #[test]
    fn every_kind_comes_back_as_it_went() {
        let file = Ref::File {
            path: "src/a.rs".into(),
            line: Some(3),
        };
        let all = vec![
            Block::text("a **b**"),
            Block::Code {
                text: "fn a() {}".into(),
                lang: Some("rust".into()),
                at: Some(file.clone()),
            },
            Block::Diff {
                file: file.clone(),
                before: None,
                after: Some("ab".into()),
                added: 2,
                removed: 0,
            },
            Block::Table {
                columns: vec![Column {
                    label: "size".into(),
                    unit: Some(Unit::Bytes),
                }],
                rows: vec![
                    vec![Cell::Number(2048.0)],
                    vec![Cell::Words("x".into())],
                    vec![Cell::Link {
                        text: "a".into(),
                        link: file,
                    }],
                    vec![Cell::Empty(())],
                ],
            },
            Block::Series {
                label: "cost".into(),
                unit: Unit::Named("req/s".into()),
                points: vec![(1, 2.0), (2, 1.0)],
            },
            Block::Steps {
                steps: vec![Step {
                    label: "build".into(),
                    state: StepState::Running,
                }],
            },
            Block::Output {
                pile: "12".into(),
                from: 0,
                len: 10,
                exit: Some(1),
            },
            Block::Image {
                pile: "ff".into(),
                alt: "a chart".into(),
            },
            Block::File {
                file: Ref::File {
                    path: "/w/report.html".into(),
                    line: None,
                },
                pile: "fe".into(),
                len: 2048,
            },
            Block::Group {
                title: "g".into(),
                blocks: vec![Block::text("in")],
                folded: true,
            },
        ];
        for block in all {
            let text = serde_json::to_string(&block).unwrap();
            assert_eq!(
                serde_json::from_str::<Block>(&text).unwrap(),
                block,
                "{text}"
            );
            assert_ne!(block.say(), "");
        }
    }

    #[test]
    fn a_kind_from_a_newer_version_is_shown_by_its_words_and_passed_on_whole() {
        let sent = json!({"kind":"globe","say":"a globe over Oslo","lat":59.9});
        let block: Block = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(block.say(), "a globe over Oslo");
        assert_eq!(serde_json::to_value(&block).unwrap(), sent);
        let nested = json!({"kind":"group","title":"t","blocks":[sent],"folded":false});
        let group: Block = serde_json::from_value(nested.clone()).unwrap();
        assert_eq!(serde_json::to_value(&group).unwrap(), nested);
    }

    #[test]
    fn values_read_as_a_person_writes_them() {
        assert_eq!(Unit::Bytes.say(1536.0), "1.5 KB");
        assert_eq!(Unit::Tokens.say(426_000.0), "426k tokens");
        assert_eq!(Unit::Ms.say(72_000.0), "1 m 12 s");
        assert_eq!(Unit::Ms.say(250.0), "250 ms");
        assert_eq!(Unit::Usd.say(1.5), "$1.50");
    }
}
