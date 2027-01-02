//! What the agent says during a turn, as events of the log: its words as they come (live) and
//! as one reply, each call it tells of and how it ended, and its plan. A call the agent never
//! ends is closed at the turn's end as not known to have ended.

use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};

use super::client::{Request, StopReason};
use crate::native::files;
use crate::native::tools::shown_path;
use crate::session::block::{Block, Ref, Step, StepState};
use crate::session::event::{Body, Call, Part, RunEnd, Stop};
use crate::session::ids::{ItemId, PileId};
use crate::session::journal::Journal;
use crate::session::live::{Delta, DeltaOf, Live};
use crate::session::log::LogError;
use crate::session::pile::Piles;

/// The most of what a call's raw output that is shown.
const RAW_MAX: usize = 4000;

/// One turn: the prompt sent, and what the agent has said of it so far.
pub(super) struct Turn {
    /// The prompt sent; its answer ends the turn.
    pub request: Request,
    /// The log's last event when the prompt was sent.
    pub upto: u64,
    /// The reply being spoken: its id and its words so far.
    reply: Option<(ItemId, String)>,
    /// What thinking is shown under, live only.
    thought: Option<ItemId>,
    /// The calls told of in this turn and not ended.
    calls: Vec<Open>,
}

/// A call told of, as the agent last described it.
struct Open {
    seen: Value,
    call: Call,
}

impl Turn {
    pub fn new(request: Request, upto: u64) -> Self {
        Self {
            request,
            upto,
            reply: None,
            thought: None,
            calls: Vec::new(),
        }
    }

    /// The agent's last description of the call of this id, where it told of it.
    pub fn seen(&self, id: &str) -> Option<Value> {
        self.calls
            .iter()
            .find(|open| open.call.id.as_str() == id)
            .map(|open| open.seen.clone())
    }

    /// One `session/update` of the turn itself.
    pub fn update(
        &mut self,
        journal: &Journal,
        live: &Live,
        piles: &Piles,
        cwd: &Path,
        update: &Value,
    ) -> Result<(), LogError> {
        match text(update, "/sessionUpdate") {
            Some("agent_message_chunk") => {
                if let Some(more) = text(update, "/content/text") {
                    self.say(live, more);
                }
            }
            Some("agent_thought_chunk") => {
                if let Some(more) = text(update, "/content/text") {
                    self.think(live, more);
                }
            }
            Some(kind @ ("tool_call" | "tool_call_update")) => {
                let id = text(update, "/toolCallId").unwrap_or_default().to_owned();
                if kind == "tool_call" {
                    self.called(journal, update)?;
                } else {
                    self.changed(update);
                }
                if let Some(how) = over(update) {
                    self.close(journal, piles, cwd, &id, how)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn say(&mut self, live: &Live, more: &str) {
        let (id, words) = self
            .reply
            .get_or_insert_with(|| (ItemId::fresh(), String::new()));
        words.push_str(more);
        live.send(Delta {
            item: id.clone(),
            of: DeltaOf::Text(more.to_owned()),
        });
    }

    fn think(&mut self, live: &Live, more: &str) {
        let id = self.thought.get_or_insert_with(ItemId::fresh);
        live.send(Delta {
            item: id.clone(),
            of: DeltaOf::Thinking(more.to_owned()),
        });
    }

    /// A call is told of: the words before it are a reply that ends in it.
    fn called(&mut self, journal: &Journal, seen: &Value) -> Result<(), LogError> {
        let Some(call) = call_of(seen) else {
            return Ok(());
        };
        if let Some(open) = self.calls.iter_mut().find(|open| open.call.id == call.id) {
            overlay(&mut open.seen, seen);
            open.call = call;
            return Ok(());
        }
        let (id, words) = self
            .reply
            .take()
            .unwrap_or_else(|| (ItemId::fresh(), String::new()));
        let mut parts = Vec::new();
        if !words.is_empty() {
            parts.push(Part::Text { text: words });
        }
        parts.push(Part::Call(call.clone()));
        journal.append(Body::Replied {
            id,
            upto: self.upto,
            parts,
            stop: Stop::Calls,
            request: None,
            kept: None,
            used: None,
        })?;
        self.calls.push(Open {
            seen: seen.clone(),
            call,
        });
        Ok(())
    }

    /// A call told of more completely: only what is there changes.
    fn changed(&mut self, update: &Value) {
        let Some(id) = text(update, "/toolCallId") else {
            return;
        };
        let Some(open) = self
            .calls
            .iter_mut()
            .find(|open| open.call.id.as_str() == id)
        else {
            return;
        };
        overlay(&mut open.seen, update);
        if let Some(call) = call_of(&open.seen) {
            open.call = call;
        }
    }

    /// The call ended, by what the agent last said of it.
    fn close(
        &mut self,
        journal: &Journal,
        piles: &Piles,
        cwd: &Path,
        id: &str,
        how: RunEnd,
    ) -> Result<(), LogError> {
        let Some(at) = self
            .calls
            .iter()
            .position(|open| open.call.id.as_str() == id)
        else {
            return Ok(());
        };
        let open = self.calls.remove(at);
        let mut shown = shown(&open.seen, piles, cwd);
        if let RunEnd::Failed { .. } = how
            && shown.is_empty()
        {
            shown.push(Block::text("It failed, and the agent said no more."));
        }
        journal.append(Body::Ran {
            call: open.call.id,
            how,
            shown,
            full: None,
            touched: vec![],
        })?;
        Ok(())
    }

    /// The gate refused the call the agent asked leave for: it is in the log as told of, if it
    /// was not, and as denied.
    pub fn refused(&mut self, journal: &Journal, seen: &Value, why: &str) -> Result<(), LogError> {
        let Some(id) = text(seen, "/toolCallId").map(str::to_owned) else {
            return Ok(());
        };
        self.called(journal, seen)?;
        let Some(at) = self
            .calls
            .iter()
            .position(|open| open.call.id.as_str() == id)
        else {
            return Ok(());
        };
        let open = self.calls.remove(at);
        journal.append(Body::Ran {
            call: open.call.id,
            how: RunEnd::Denied(why.to_owned()),
            shown: vec![Block::text(format!("Refused: {why}"))],
            full: None,
            touched: vec![],
        })?;
        Ok(())
    }

    /// The turn ended as the agent said it did: the words still coming are a reply, and a call
    /// it never ended is marked so.
    pub fn finish(&mut self, journal: &Journal, reason: &StopReason) -> Result<(), LogError> {
        let stop = match reason {
            StopReason::MaxTokens | StopReason::MaxTurnRequests => Stop::Length,
            StopReason::Refusal => Stop::Refused,
            StopReason::Cancelled => Stop::Cut,
            StopReason::EndTurn | StopReason::Other(_) => Stop::Done,
        };
        self.flush(journal, stop)?;
        for open in self.calls.drain(..) {
            journal.append(Body::Ran {
                call: open.call.id,
                how: RunEnd::Unknown,
                shown: vec![Block::text(
                    "It did not say how this ended. Check before you repeat it.",
                )],
                full: None,
                touched: vec![],
            })?;
        }
        Ok(())
    }

    /// The turn was cut short, by its agent ending or by the silence limit.
    pub fn abandon(&mut self, journal: &Journal) -> Result<(), LogError> {
        self.flush(journal, Stop::Cut)?;
        for open in self.calls.drain(..) {
            journal.append(Body::Ran {
                call: open.call.id,
                how: RunEnd::Unknown,
                shown: vec![Block::text(
                    "Interrupted: it may or may not have had its effect. Check before you repeat it.",
                )],
                full: None,
                touched: vec![],
            })?;
        }
        Ok(())
    }

    fn flush(&mut self, journal: &Journal, stop: Stop) -> Result<(), LogError> {
        let Some((id, words)) = self.reply.take() else {
            return Ok(());
        };
        if words.trim().is_empty() {
            return Ok(());
        }
        journal.append(Body::Replied {
            id,
            upto: self.upto,
            parts: vec![Part::Text { text: words }],
            stop,
            request: None,
            kept: None,
            used: None,
        })?;
        Ok(())
    }
}

/// The agent's plan, as steps of the log.
pub(super) fn plan(update: &Value) -> Option<Body> {
    let entries = update.get("entries")?.as_array()?;
    let steps: Vec<Step> = entries
        .iter()
        .map(|entry| Step {
            label: text(entry, "/content").unwrap_or_default().to_owned(),
            state: match text(entry, "/status") {
                Some("in_progress") => StepState::Running,
                Some("completed") => StepState::Done,
                _ => StepState::Waiting,
            },
        })
        .collect();
    let words: Vec<String> = steps
        .iter()
        .map(|step| format!("{}: {}", step.label, step.state.word()))
        .collect();
    Some(Body::Told {
        key: "plan".to_owned(),
        value: serde_json::to_value(Block::Steps { steps }).ok()?,
        text: words.join("\n"),
        quoted: None,
    })
}

fn text<'a>(at: &'a Value, pointer: &str) -> Option<&'a str> {
    at.pointer(pointer).and_then(Value::as_str)
}

fn call_of(seen: &Value) -> Option<Call> {
    let id = text(seen, "/toolCallId")?;
    Some(Call {
        id: id.into(),
        name: text(seen, "/name")
            .or_else(|| text(seen, "/title"))
            .or_else(|| text(seen, "/kind"))
            .unwrap_or("tool")
            .to_owned(),
        input: seen.get("rawInput").cloned().unwrap_or_else(|| json!({})),
    })
}

/// Whether the call is over, and how.
fn over(seen: &Value) -> Option<RunEnd> {
    match text(seen, "/status") {
        Some("completed") => Some(RunEnd::Ok),
        Some("failed") => Some(RunEnd::Failed { exit: None }),
        _ => None,
    }
}

/// What the agent says a call did: its text, its changes, its output.
fn shown(seen: &Value, piles: &Piles, cwd: &Path) -> Vec<Block> {
    let mut shown: Vec<Block> = Vec::new();
    for item in seen
        .get("content")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        match text(item, "/type") {
            Some("content") => shown.extend(content(item.get("content"), piles)),
            Some("diff") => shown.extend(diff(item, piles, cwd)),
            Some("terminal") => shown.push(Block::text(format!(
                "It ran in a terminal of the agent's own ({}).",
                text(item, "/terminalId").unwrap_or("?")
            ))),
            _ => {}
        }
    }
    if shown.is_empty()
        && let Some(raw) = seen.get("rawOutput")
        && !raw.is_null()
    {
        shown.push(Block::text(cut(&raw.to_string(), RAW_MAX)));
    }
    shown
}

fn content(block: Option<&Value>, piles: &Piles) -> Vec<Block> {
    let one = |block: &Value| {
        let shown = showing(block, piles);
        shown.unwrap_or_else(|| Block::text("something the agent showed, which could not be kept"))
    };
    block.map(one).into_iter().collect()
}

/// `None`: it is a file, and could not be kept.
fn showing(block: &Value, piles: &Piles) -> Option<Block> {
    let words = |at: &str| Some(Block::text(text(block, at).unwrap_or_default()));
    match text(block, "/type") {
        Some("text") => words("/text"),
        Some("resource_link") => words("/uri"),
        Some("resource") if text(block, "/resource/text").is_some() => words("/resource/text"),
        Some("resource") => {
            let name = text(block, "/resource/uri").unwrap_or_default();
            kept(block, "/resource/blob", piles).map(|held| held.named(name))
        }
        Some("audio") => {
            kept(block, "/data", piles).map(|held| held.named("a sound of the agent's"))
        }
        Some("image") => kept(block, "/data", piles).map(|Held { pile, .. }| Block::Image {
            pile,
            alt: "an image the agent showed".to_owned(),
        }),
        _ => Some(Block::text(cut(&block.to_string(), RAW_MAX))),
    }
}

/// Bytes that the agent sent, in a pile of the session.
struct Held {
    pile: PileId,
    len: u64,
}

impl Held {
    fn named(self, name: &str) -> Block {
        Block::File {
            file: Ref::File {
                path: name.to_owned(),
                line: None,
            },
            pile: self.pile,
            len: self.len,
        }
    }
}

/// The bytes at `at` of a block, which are base64 there.
fn kept(block: &Value, at: &str, piles: &Piles) -> Option<Held> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(text(block, at)?);
    let bytes = bytes.ok()?;
    let len = bytes.len() as u64;
    piles.keep(&bytes).ok().map(|pile| Held { pile, len })
}

fn diff(item: &Value, piles: &Piles, cwd: &Path) -> Vec<Block> {
    let Some(path) = text(item, "/path") else {
        return vec![];
    };
    let at = crate::native::gate::act::real(&crate::native::tools::resolve(cwd, path));
    let keep = |text: Option<&str>| text.and_then(|text| piles.keep(text.as_bytes()).ok());
    let before = text(item, "/oldText");
    let after = text(item, "/newText");
    let (added, removed) = files::counts(before.unwrap_or_default(), after.unwrap_or_default());
    vec![Block::Diff {
        file: Ref::File {
            path: shown_path(cwd, &at),
            line: None,
        },
        before: keep(before),
        after: keep(after),
        added,
        removed,
    }]
}

/// `more` over `into`: a field left out or null leaves what was there.
pub(super) fn overlay(into: &mut Value, more: &Value) {
    let (Some(into), Some(more)) = (into.as_object_mut(), more.as_object()) else {
        return;
    };
    for (key, value) in more {
        if !value.is_null() {
            into.insert(key.clone(), value.clone());
        }
    }
}

fn cut(text: &str, max: usize) -> String {
    let cut: String = text.chars().take(max).collect();
    if cut.len() < text.len() {
        format!("{cut}\n[..]")
    } else {
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_an_agent_shows_are_kept_and_its_words_are_words() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let back = |block: Value| content(Some(&block), &piles).remove(0);
        let blob = json!({ "type": "resource", "resource": { "uri": "x.bin", "blob": "eA==" } });
        assert!(matches!(back(blob), Block::File { len: 1, .. }));
        let held = json!({ "type": "resource", "resource": { "uri": "x", "text": "held" } });
        assert_eq!(back(held), Block::text("held"));
        let sound = json!({ "type": "audio", "data": "%%", "mimeType": "audio/wav" });
        assert!(back(sound).say().contains("could not be kept"));
    }
}
