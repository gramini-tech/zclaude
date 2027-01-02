//! How the terminal draws what a session's stream says: each message as the lines that go into
//! the scrollback once it is finished.

use serde::Deserialize as _;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::Running;
use crate::agui::event::Message;
use crate::agui::screen::{blocks_of, is_void, ours};
use crate::agui::words;
use crate::native::opinion::FIRED;
use crate::session::ask::Ask;
use crate::session::block::Block;
use crate::session::event::{Author, RunEnd};
use crate::session::reading::CHILD;
use crate::ui::blocks::{Look, folded, indent, render, render_all};
use crate::ui::markdown::{BOLD, DIM, Face, Span, inked, wrap};
use crate::ui::theme::Ink;

/// The lines of a call's output that are printed.
const SHOWN: usize = 3;

pub(super) fn said(look: Look, text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let pointer = look.mark("❯ ", "> ");
    out.extend(wrap(look, &[Span::new(text, BOLD)], pointer, "  "));
    out
}

pub(super) fn note(look: Look, mark: &str, text: &str, face: Face) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let pad = " ".repeat(crate::ui::ansi::width(mark) + 1);
    wrap(look, &[Span::new(text, face)], &format!("{mark} "), &pad)
}

/// What nobody at a screen said: another session, or the harness.
pub(super) fn said_by_another(look: Look, message: &Message) -> Vec<String> {
    let text = message.words();
    let from = look.mark("↳", ">");
    match mark::<Author>(message, "by") {
        Some(Author::Session { session }) => {
            note(look, from, &format!("from session {session}: {text}"), DIM)
        }
        // The harness's words ahead of it name who wrote.
        Some(Author::Peer(_)) => note(look, from, &text, DIM),
        _ => note(look, look.mark("·", "-"), &text, DIM),
    }
}

/// One mark of ours on a message, where it has it.
pub(super) fn mark<T: DeserializeOwned>(message: &Message, name: &str) -> Option<T> {
    let marks = ours(message.metadata.as_ref())?;
    T::deserialize(marks.get(name)?).ok()
}

fn text_of<'a>(message: &'a Message, name: &str) -> &'a str {
    let field = message.field(name).and_then(Value::as_str);
    field.unwrap_or_default()
}

/// An activity of a session: what it is about, in its own words where nothing better is known.
pub(super) fn activity(look: Look, message: &Message) -> Vec<String> {
    let say = text_of(message, "say");
    let dot = look.mark("·", "-");
    match message.activity().unwrap_or_default() {
        "opened" => wrap(look, &[Span::dim(say)], "", ""),
        // It stands in the live rows until it is answered.
        "asked" => Vec::new(),
        "told" => told(look, message),
        "shown" => {
            let mut lines = note(look, look.mark("❯", ">"), text_of(message, "asked"), DIM);
            let blocks = message.field("blocks").map(Vec::<Block>::deserialize);
            let blocks = blocks.and_then(Result::ok).unwrap_or_default();
            lines.extend(indent(render_all(&blocks, look.indented(2)), 2));
            lines
        }
        "rewound" => note(look, look.mark("↶", "<"), say, inked(Ink::Yellow)),
        "closed" => note(look, look.mark("■", "x"), say, DIM),
        "ended" if message.field("how").and_then(Value::as_str) == Some("stopped") => {
            note(look, look.mark("■", "x"), say, DIM)
        }
        "ended" => note(look, look.mark("✘", "!"), say, inked(Ink::Red)),
        _ => note(look, dot, say, DIM),
    }
}

/// The answer to a question, on a line of its own.
pub(super) fn answered(look: Look, message: &Message) -> Vec<String> {
    let Some(ask) = asked(message) else {
        return Vec::new();
    };
    let answer = message.field("answer").unwrap_or(&Value::Null);
    let by = Author::deserialize(&answer["by"]).unwrap_or(Author::Harness);
    let who = words::answerer(&by, answer["assumed"] == true);
    let said = crate::deck::asks::words(&ask, &answer["value"]);
    let text = format!("{} {} {said} ({who})", ask.title, look.mark("→", "->"));
    note(look, "?", &text, DIM)
}

pub(super) fn asked(message: &Message) -> Option<Ask> {
    let Some(crate::agui::event::Content::Object(fields)) = &message.content else {
        return None;
    };
    Ask::deserialize(Value::Object(fields.clone())).ok()
}

/// A fact the model was told, where it is of interest to a person: a rule that fired, a child, an
/// agent's plan and what it has to say.
fn told(look: Look, message: &Message) -> Vec<String> {
    let dot = look.mark("·", "-");
    let (key, text) = (text_of(message, "key"), text_of(message, "text"));
    let value = message.field("value").unwrap_or(&Value::Null);
    if let Some(rule) = key.strip_prefix(FIRED) {
        if text.is_empty() && value["wants"] != "change" {
            return Vec::new();
        }
        let said = text.lines().next().unwrap_or_default();
        return note(look, dot, format!("rule {rule} {said}").trim_end(), DIM);
    }
    if key.starts_with(CHILD) && !value["outcome"].is_string() {
        return Vec::new();
    }
    if key.starts_with(CHILD) {
        return note(look, look.mark("⑂", ">"), text_of(message, "say"), DIM);
    }
    match key {
        "plan" => Block::deserialize(value)
            .map_or_else(|_| Vec::new(), |plan| indent(render(&plan, look), 2)),
        "notice" => note(look, dot, text, DIM),
        _ => Vec::new(),
    }
}

/// The mark of a call that ended so, and what is to be said of the end.
fn end(look: Look, how: &RunEnd) -> (&'static str, Face, Option<String>) {
    let bad = (look.mark("✘", "!"), inked(Ink::Red));
    match how {
        RunEnd::Ok => (look.mark("✔", "+"), inked(Ink::Green), None),
        RunEnd::Stopped => (look.mark("■", "x"), DIM, words::ended(how)),
        RunEnd::Unknown => ("?", inked(Ink::Yellow), words::ended(how)),
        RunEnd::Failed { exit: None } => (bad.0, bad.1, None),
        _ => (bad.0, bad.1, words::ended(how)),
    }
}

/// What a call showed, sorted by how it is told.
#[derive(Default)]
struct Shown {
    facts: Vec<String>,
    /// The number of what it printed.
    printed: Option<String>,
    lines: Vec<String>,
    is_change: bool,
}

impl Shown {
    fn of(look: Look, message: &Message) -> Self {
        let mut shown = Self::default();
        for block in shown_by(message) {
            shown.add(block, look);
        }
        shown
    }

    fn add(&mut self, block: Block, look: Look) {
        match block {
            Block::Diff { added, removed, .. } => {
                self.is_change = true;
                self.facts.push(format!("+{added} -{removed}"));
            }
            Block::Output { pile, .. } => self.printed = Some(pile.to_string()),
            other => self.lines.extend(render(&other, look.indented(4))),
        }
    }

    /// What a command printed, what went wrong and a warning about an edit are worth reading; what
    /// was only read is counted.
    const fn is_worth_it(&self, is_ok: bool) -> bool {
        self.printed.is_some() || self.is_change || !is_ok
    }

    /// What is said of it in the call's own line.
    fn facts(&self, is_ok: bool) -> Vec<String> {
        let mut facts = self.facts.clone();
        let more = !is_ok || self.lines.len() > SHOWN;
        let printed = self.printed.iter().filter(|_| more);
        facts.extend(printed.map(|pile| format!("#{pile}")));
        let is_counted = !self.is_worth_it(is_ok) && !self.lines.is_empty();
        facts.extend(is_counted.then(|| format!("{} lines", self.lines.len())));
        facts
    }
}

/// The blocks of a result; its words where they are all.
fn shown_by(message: &Message) -> Vec<Block> {
    let blocks = blocks_of(message);
    let words = message.words();
    if blocks.is_empty() && !words.is_empty() {
        return vec![Block::text(words)];
    }
    blocks
}

/// A finished call: its line, and as much of what it showed as is worth the scrollback.
pub(super) fn ran(look: Look, call: Option<&Running>, message: &Message) -> Vec<String> {
    if is_void(message.metadata.as_ref()) {
        return Vec::new();
    }
    let how = mark(message, "how").unwrap_or(RunEnd::Unknown);
    let is_ok = how == RunEnd::Ok;
    let (sign, face, said) = end(look, &how);
    let shown = Shown::of(look, message);
    let name = call.map_or("call", |c| c.name.as_str());
    let about = call.map_or("", |c| c.about.as_str());
    let mut spans = vec![
        Span::new(format!("{sign} "), face),
        Span::new(name, BOLD),
        Span::plain(format!(" {about}")),
    ];
    let dot = look.mark("·", "-");
    let facts = said.into_iter().chain(shown.facts(is_ok));
    spans.extend(facts.map(|fact| Span::dim(format!(" {dot} {fact}"))));
    let mut out = folded(wrap(look, &spans, "", "    "), 2, look);
    let lines = shown.is_worth_it(is_ok).then_some(shown.lines);
    out.extend(indent(folded(lines.unwrap_or_default(), SHOWN, look), 4));
    out
}
