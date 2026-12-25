//! A session as the screen reads it: each event comes in once, what is finished comes out as
//! lines for the scrollback, and what still stands (running calls, words on their way, asks,
//! what was said and not yet taken) is kept for the live rows. State is `session::reading`'s.

use std::collections::BTreeMap;
use std::path::Path;

use crate::harness::{Delta, DeltaOf};
use crate::native::opinion::FIRED;
use crate::session::ask::Ask;
use crate::session::block::{Block, say_all};
use crate::session::event::{
    Author, Body, Event, Fault, ListChange, Part, RunEnd, Stop, TurnEnd, WakeResult, calls,
};
use crate::session::ids::{AskId, CallId, ItemId};
use crate::session::options::Chosen;
use crate::session::reading::{CHILD, Glance, Reading as _, live};
use crate::ui::blocks::{Look, folded, indent, render, render_all, summary};
use crate::ui::markdown::{self, BOLD, DIM, Face, Span, inked, row, wrap};
use crate::ui::theme::Ink;

/// A call that has no result yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub name: String,
    pub about: String,
    pub since_ms: u64,
}

/// Something said during a turn that the model has not read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub seq: u64,
    pub id: ItemId,
    pub text: String,
}

/// A file that a rewind would put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Back {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Default)]
pub struct View {
    events: Vec<Event>,
    glance: Glance,
    chosen: Chosen,
    calls: BTreeMap<CallId, Running>,
    held: Vec<Held>,
    asked: BTreeMap<AskId, Ask>,
    /// The words of the reply on its way.
    stream: String,
    /// The source of the last reply that had words: what `/copy` takes.
    reply: String,
    seq: u64,
    /// Thoughts came since the last event.
    thinks: bool,
}

fn said_line(look: Look, text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let pointer = look.mark("❯ ", "> ");
    out.extend(wrap(look, &[Span::new(text, BOLD)], pointer, "  "));
    out
}

fn note(look: Look, mark: &str, text: &str, face: Face) -> Vec<String> {
    let pad = " ".repeat(crate::ui::ansi::width(mark) + 1);
    wrap(look, &[Span::new(text, face)], &format!("{mark} "), &pad)
}

fn fault_lines(look: Look, fault: &Fault) -> Vec<String> {
    let text = if fault.next.is_empty() {
        fault.what.clone()
    } else {
        format!("{}\n{}", fault.what, fault.next)
    };
    note(look, look.mark("✘", "!"), &text, inked(Ink::Red))
}

/// A fact the model was told, where it is of interest to a person: a rule that fired, a child, an
/// agent's plan and what it has to say.
fn told(look: Look, key: &str, value: &serde_json::Value, text: &str) -> Vec<String> {
    let dot = look.mark("·", "-");
    if let Some(rule) = key.strip_prefix(FIRED) {
        let wants = value.get("wants").and_then(serde_json::Value::as_str);
        if text.is_empty() && wants != Some("change") {
            return Vec::new();
        }
        let said = text.lines().next().unwrap_or_default();
        return note(look, dot, format!("rule {rule} {said}").trim_end(), DIM);
    }
    if key.starts_with(CHILD) {
        let outcome = value.get("outcome").and_then(serde_json::Value::as_str);
        return outcome.map_or_else(Vec::new, |outcome| {
            let mark = look.mark("⑂", ">");
            note(look, mark, &format!("a member works on: {outcome}"), DIM)
        });
    }
    match key {
        "plan" => serde_json::from_value::<Block>(value.clone())
            .map_or_else(|_| Vec::new(), |plan| indent(render(&plan, look), 2)),
        "notice" => note(look, dot, text, DIM),
        _ => Vec::new(),
    }
}

/// The lines of a call's output that are printed.
const SHOWN: usize = 3;

/// A finished call: its line, and as much of what it showed as is worth the scrollback.
fn ran(look: Look, call: Option<&Running>, how: &RunEnd, shown: &[Block]) -> Vec<String> {
    let (mark, face, end) = match how {
        RunEnd::Ok => (look.mark("✔", "+"), inked(Ink::Green), None),
        RunEnd::Failed { exit } => (
            look.mark("✘", "!"),
            inked(Ink::Red),
            exit.map(|code| format!("exit {code}")),
        ),
        RunEnd::Denied(why) => (
            look.mark("✘", "!"),
            inked(Ink::Red),
            Some(format!("denied: {why}")),
        ),
        RunEnd::Stopped => (look.mark("■", "x"), DIM, Some("stopped".to_owned())),
        RunEnd::TimedOut => (
            look.mark("✘", "!"),
            inked(Ink::Red),
            Some("timed out".into()),
        ),
        RunEnd::Unknown => (
            "?",
            inked(Ink::Yellow),
            Some("nobody knows what it did".into()),
        ),
    };
    let mut facts: Vec<String> = end.into_iter().collect();
    let mut printed = None;
    let mut rest: Vec<&Block> = Vec::new();
    for block in shown {
        match block {
            Block::Diff { added, removed, .. } => facts.push(format!("+{added} -{removed}")),
            Block::Output { pile, .. } => {
                printed = Some(pile);
            }
            other => rest.push(other),
        }
    }
    let lines: Vec<String> = rest
        .iter()
        .flat_map(|b| render(b, look.indented(4)))
        .collect();
    let changed = shown.iter().any(|b| matches!(b, Block::Diff { .. }));
    // What a command printed, what went wrong and a warning about an edit are worth reading; what
    // was only read is counted.
    if let Some(pile) = printed
        && (*how != RunEnd::Ok || lines.len() > SHOWN)
    {
        facts.push(format!("#{pile}"));
    }
    let show = printed.is_some() || changed || *how != RunEnd::Ok;
    if !show && !lines.is_empty() {
        facts.push(format!("{} lines", lines.len()));
    }
    let name = call.map_or("call", |c| c.name.as_str());
    let about = call.map_or("", |c| c.about.as_str());
    let mut spans = vec![
        Span::new(format!("{mark} "), face),
        Span::new(name, BOLD),
        Span::plain(format!(" {about}")),
    ];
    for fact in facts {
        spans.push(Span::dim(format!(" {} {fact}", look.mark("·", "-"))));
    }
    let mut out = folded(wrap(look, &spans, "", "    "), 2, look);
    if show {
        out.extend(indent(folded(lines, SHOWN, look), 4));
    }
    out
}

impl View {
    /// The last event read: where a stream goes on.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    #[must_use]
    pub fn working(&self) -> bool {
        !self.glance.unanswered().is_empty()
    }

    /// Whether the model is known to think, and when the last thing happened.
    #[must_use]
    pub fn quiet(&self) -> (bool, Option<u64>) {
        (self.thinks, self.events.last().map(|e| e.at_ms))
    }

    /// The folder it works in.
    fn folder(&self) -> &Path {
        self.glance.opened().map_or(Path::new(""), |o| &o.cwd)
    }

    #[must_use]
    pub fn glance(&self) -> &Glance {
        &self.glance
    }

    /// What it is set to.
    #[must_use]
    pub const fn chosen(&self) -> &Chosen {
        &self.chosen
    }

    #[must_use]
    pub fn asks(&self) -> Vec<Ask> {
        self.glance.out().asks.into_iter().map(|a| a.ask).collect()
    }

    pub fn running(&self) -> impl Iterator<Item = &Running> {
        self.calls.values()
    }

    #[must_use]
    pub fn held(&self) -> &[Held] {
        &self.held
    }

    #[must_use]
    pub fn stream(&self) -> &str {
        &self.stream
    }

    #[must_use]
    pub fn reply(&self) -> &str {
        &self.reply
    }

    #[must_use]
    pub fn room(&self) -> Option<u64> {
        self.glance.out().room
    }

    /// The prompts a rewind can go to: those of this conversation, as (event, text).
    #[must_use]
    pub fn prompts(&self) -> Vec<(u64, String)> {
        live(&self.events)
            .iter()
            .filter_map(|event| match &event.body {
                Body::Said {
                    by: Author::Owner { .. },
                    content,
                    ..
                } => Some((event.seq, say_all(content))),
                _ => None,
            })
            .collect()
    }

    /// The files that going back to just before event `to` puts back, with the lines each
    /// changed by since.
    #[must_use]
    pub fn back_to(&self, to: u64) -> Vec<Back> {
        let mut files: BTreeMap<&str, Back> = BTreeMap::new();
        for event in live(&self.events).into_iter().filter(|e| e.seq >= to) {
            let (Body::Ran { touched, .. } | Body::Rewound { touched, .. }) = &event.body else {
                continue;
            };
            for one in touched {
                files.entry(&one.path).or_insert_with(|| Back {
                    path: one.path.clone(),
                    added: 0,
                    removed: 0,
                });
            }
            let Body::Ran { shown, .. } = &event.body else {
                continue;
            };
            for block in shown {
                if let Block::Diff {
                    file,
                    added,
                    removed,
                    ..
                } = block
                    && let Some(back) = files.get_mut(file.say().as_str())
                {
                    back.added += added;
                    back.removed += removed;
                }
            }
        }
        files.into_values().collect()
    }

    pub fn delta(&mut self, delta: &Delta) {
        match &delta.of {
            // Blank lines before the first word are nothing to look at yet.
            DeltaOf::Text(text) if self.stream.is_empty() => {
                self.stream.push_str(text.trim_start());
            }
            DeltaOf::Text(text) => self.stream.push_str(text),
            DeltaOf::Thinking(_) => self.thinks = true,
            DeltaOf::Again(_) => self.stream.clear(),
        }
    }

    fn release(&mut self, look: Look, out: &mut Vec<String>, take: impl Fn(&Held) -> bool) {
        let (now, later): (Vec<Held>, Vec<Held>) =
            std::mem::take(&mut self.held).into_iter().partition(take);
        self.held = later;
        for held in now {
            out.extend(said_line(look, &held.text));
        }
    }

    /// Take one event; the lines that are finished because of it. An event read before changes
    /// nothing.
    pub fn take(&mut self, event: Event, look: Look) -> Vec<String> {
        if event.seq <= self.seq {
            return Vec::new();
        }
        self.seq = event.seq;
        self.thinks = false;
        let busy = self.working();
        // What the event is about, as it stood before it.
        let lines = self.lines(&event, busy, look);
        let rewound = matches!(event.body, Body::Rewound { .. });
        self.glance.take(&event);
        self.chosen.take(&event);
        self.events.push(event);
        if rewound {
            self.glance = Glance::of(live(&self.events));
            self.chosen = Chosen::default();
            for event in live(&self.events) {
                self.chosen.take(event);
            }
        }
        lines
    }

    fn lines(&mut self, event: &Event, busy: bool, look: Look) -> Vec<String> {
        let mut out = Vec::new();
        match &event.body {
            Body::Opened(o) => {
                let id: String = o.id.as_str().chars().take(8).collect();
                let text = format!("session {id} on {}: {}", o.harness, o.cwd.display());
                out.push(row(look, &[Span::dim(text)]));
            }
            Body::Said { id, by, content } => {
                let text = say_all(content);
                match by {
                    Author::Owner { .. } if busy => self.held.push(Held {
                        seq: event.seq,
                        id: id.clone(),
                        text,
                    }),
                    Author::Owner { .. } => out = said_line(look, &text),
                    Author::Session { session } => {
                        let text = format!("from session {session}: {text}");
                        out = note(look, look.mark("↳", ">"), &text, DIM);
                    }
                    Author::Harness => out = note(look, look.mark("·", "-"), &text, DIM),
                }
            }
            Body::Replied {
                upto, parts, stop, ..
            } => {
                self.release(look, &mut out, |held| held.seq <= *upto);
                self.replied(event.at_ms, parts, stop, look, &mut out);
            }
            Body::Ran {
                call, how, shown, ..
            } => {
                let known = self.calls.remove(call);
                out = ran(look, known.as_ref(), how, shown);
            }
            Body::Asked(ask) => {
                self.asked.insert(ask.id.clone(), ask.clone());
            }
            Body::Answered {
                ask,
                by,
                value,
                assumed,
            } => out = self.answered(ask, by, value, *assumed, look),
            Body::Ended { said, how } => {
                self.release(look, &mut out, |held| said.contains(&held.id));
                self.calls.clear();
                self.stream.clear();
                match how {
                    TurnEnd::Done => {}
                    TurnEnd::Stopped => {
                        out.extend(note(look, look.mark("■", "x"), "stopped", DIM));
                    }
                    TurnEnd::Refused => {
                        let fault = Fault::new("The model refused.");
                        out.extend(fault_lines(look, &fault));
                    }
                    TurnEnd::Failed(fault) => out.extend(fault_lines(look, fault)),
                }
            }
            _ => out = self.other(event, look),
        }
        out
    }

    fn replied(
        &mut self,
        at_ms: u64,
        parts: &[Part],
        stop: &Stop,
        look: Look,
        out: &mut Vec<String>,
    ) {
        self.stream.clear();
        let text: Vec<&str> = parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            self.reply = text.join("\n\n");
            out.push(String::new());
            out.extend(markdown::render(&self.reply, look));
        }
        if *stop == Stop::Cut {
            out.extend(note(look, look.mark("■", "x"), "cut off here", DIM));
        }
        for call in calls(parts) {
            let about = summary(&call.input, self.folder());
            self.calls.insert(
                call.id.clone(),
                Running {
                    name: call.name.clone(),
                    about,
                    since_ms: at_ms,
                },
            );
        }
    }

    fn answered(
        &mut self,
        id: &AskId,
        by: &Author,
        value: &serde_json::Value,
        assumed: bool,
        look: Look,
    ) -> Vec<String> {
        let Some(ask) = self.asked.get(id) else {
            return Vec::new();
        };
        let who = match by {
            _ if assumed => "assumed by the team".to_owned(),
            Author::Owner { at } if at.is_empty() => "answered".to_owned(),
            Author::Owner { at } => format!("answered in the {at}"),
            Author::Session { session } => format!("answered by session {session}"),
            Author::Harness => "answered by the harness".to_owned(),
        };
        let text = format!(
            "{} {} {} ({who})",
            ask.title,
            look.mark("→", "->"),
            super::asks::words(ask, value)
        );
        note(look, "?", &text, DIM)
    }

    fn other(&mut self, event: &Event, look: Look) -> Vec<String> {
        let dot = look.mark("·", "-");
        match &event.body {
            Body::Folding { off: false } => note(look, dot, "folding the conversation up", DIM),
            Body::Folding { off: true } => note(look, dot, "nothing was folded up", DIM),
            Body::Folded { .. } => note(look, dot, "the conversation so far was folded up", DIM),
            Body::Told {
                key, value, text, ..
            } => told(look, key, value, text),
            Body::Listed { item, change } => {
                let text = self.glance.list().get(item).map_or("", |i| i.text.as_str());
                let said = match change {
                    ListChange::Add { text, .. } => format!("listed: {text}"),
                    ListChange::Close { level, .. } => {
                        let level = format!("{level:?}").to_lowercase();
                        format!("done ({level}): {text}")
                    }
                    ListChange::Drop { owner_words } => format!("dropped: {text} ({owner_words})"),
                };
                note(look, dot, &said, DIM)
            }
            Body::Noted { text, .. } => note(look, dot, &format!("noted: {text}"), DIM),
            Body::Later(later) => note(look, dot, &format!("will wake: {}", later.prompt), DIM),
            Body::Woke { result, .. } => {
                let word = match result {
                    WakeResult::Nothing => return Vec::new(),
                    WakeResult::Dropped => "called off",
                    WakeResult::Progress => "progress",
                    WakeResult::Done => "done",
                    WakeResult::Blocked => "blocked",
                    WakeResult::NeedsYou => "needs you",
                };
                note(look, dot, &format!("woke: {word}"), DIM)
            }
            Body::Set { values } => {
                let all: Vec<String> = values
                    .iter()
                    .map(|(k, v)| {
                        let v = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                        format!("{k} = {v}")
                    })
                    .collect();
                note(look, dot, &format!("set {}", all.join(", ")), DIM)
            }
            Body::Rewound { to, touched, left } => {
                self.held.clear();
                self.calls.clear();
                // Going back to a going back undoes it.
                let undone = (self.events.iter())
                    .any(|e| e.seq == *to && matches!(e.body, Body::Rewound { .. }));
                let mut text = if undone { "undone" } else { "went back" }.to_owned();
                if !touched.is_empty() {
                    let paths: Vec<&str> = touched.iter().map(|t| t.path.as_str()).collect();
                    text = format!("{text}; files put back: {}", paths.join(", "));
                }
                if !left.is_empty() {
                    text = format!("{text}\nleft as they are: {}", left.join("; "));
                }
                note(look, look.mark("↶", "<"), &text, inked(Ink::Yellow))
            }
            Body::Closed => note(look, look.mark("■", "x"), "the session has ended", DIM),
            // A kind from a newer version is shown by its words.
            Body::Other(unknown) if unknown.contains_key("say") => {
                render_all(&[Block::Other(unknown.clone())], look)
            }
            _ => Vec::new(),
        }
    }
}
