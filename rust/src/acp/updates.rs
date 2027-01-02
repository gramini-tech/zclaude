//! A session's events as the updates an editor draws. What the editor was already given word by
//! word is not sent again when the whole of it arrives.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::native::tools::about::summary;
use crate::native::tools::look::{media_type, operations};
use crate::native::tools::resolve;
use crate::session::ask::{Ask, Field, FieldKind};
use crate::session::block::{Block, Ref, StepState};
use crate::session::event::{Author, Body, Call, Event, Part, RunEnd, calls};
use crate::session::ids::{CallId, ItemId, PileId};
use crate::session::list::{Item, List, Owner, Stage};
use crate::session::live::{Delta, DeltaOf};
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Reading as _};

/// Reads a pile; `None` for one that is too large to show, or gone.
pub(super) type Read<'a> = &'a dyn Fn(&PileId) -> Option<Vec<u8>>;

/// The setting that stands for "nobody has set this".
pub(super) const UNSET: &str = "default";

#[derive(Default)]
pub(super) struct View {
    cwd: PathBuf,
    glance: Glance,
    chosen: Chosen,
    /// What the harness lets one set.
    fields: Vec<Field>,
    /// The reply on its way, and the words of it that the editor has.
    streamed: Option<(ItemId, String)>,
    /// The calls that run, and whether each is a command, whose output is no Markdown.
    calls: HashMap<CallId, bool>,
    title: String,
    /// The plan as last sent.
    plan: Vec<Value>,
}

/// An event that stands for itself, whatever came before it.
fn told(body: &Body, read: Read) -> Vec<Value> {
    match body {
        Body::Shown { blocks, .. } => vec![note(&say_blocks(blocks))],
        Body::Rang(word) => {
            let files = word.files.iter().map(|file| content_of(file, false, read));
            let files = files.map(|content| handed(&content));
            std::iter::once(note(&word.words())).chain(files).collect()
        }
        Body::Rewound { .. } => vec![note(
            "The conversation went back to before an earlier prompt: what came after it no longer counts.",
        )],
        _ => vec![],
    }
}

/// What an editor is told where `words` of a reply do not count any more: it has no way to take
/// them back.
fn starts_again(item: &ItemId, words: &str, why: &str) -> Option<Value> {
    let note = || format!("\n\n*(The reply starts again: {why})*\n\n");
    (!words.is_empty()).then(|| chunk("agent_message_chunk", item, &note()))
}

impl View {
    pub fn of(cwd: &Path) -> Self {
        Self {
            cwd: cwd.to_owned(),
            ..Self::default()
        }
    }

    pub fn offer(&mut self, fields: Vec<Field>) {
        self.fields = fields;
    }

    pub const fn glance(&self) -> &Glance {
        &self.glance
    }

    /// Words on their way.
    pub fn delta(&mut self, delta: &Delta) -> Option<Value> {
        let item = &delta.item;
        match &delta.of {
            DeltaOf::Text(text) => {
                if self.streamed.as_ref().is_none_or(|(of, _)| of != item) {
                    self.streamed = Some((item.clone(), String::new()));
                }
                let (_, words) = self.streamed.as_mut()?;
                let has = shown_of(words).len();
                words.push_str(text);
                let more = shown_of(words).get(has..)?;
                (!more.is_empty()).then(|| chunk("agent_message_chunk", item, more))
            }
            DeltaOf::Thinking(text) => Some(chunk("agent_thought_chunk", item, text)),
            // An editor is told of a call once it is whole.
            DeltaOf::Call(_) | DeltaOf::Input(_) => None,
            DeltaOf::Again(why) => {
                let (_, words) = self.streamed.take()?;
                starts_again(item, &words, why)
            }
        }
    }

    /// What an event changes on the editor's side. `ours`: something the editor said itself.
    pub fn take(&mut self, event: &Event, ours: bool, read: Read) -> Vec<Value> {
        let asked = match &event.body {
            Body::Answered { ask, .. } => self.glance.ask(ask).cloned(),
            _ => None,
        };
        let was_set = self.chosen.clone();
        self.glance.take(event);
        self.chosen.take(event);
        let mut out = self.event(event, ours, asked.as_ref(), read);
        if self.glance.title() != self.title {
            self.glance.title().clone_into(&mut self.title);
            out.push(json!({ "sessionUpdate": "session_info_update", "title": self.title }));
        }
        if self.chosen != was_set && !self.fields.is_empty() {
            out.push(json!({
                "sessionUpdate": "config_option_update", "configOptions": self.settings(None),
            }));
        }
        out
    }

    fn event(&mut self, event: &Event, ours: bool, asked: Option<&Ask>, read: Read) -> Vec<Value> {
        match &event.body {
            Body::Said { id, by, content } if !ours && matches!(by, Author::Owner { .. }) => {
                let shown = content.iter().map(|block| content_of(block, false, read));
                shown
                    .map(|content| {
                        json!({
                            "sessionUpdate": "user_message_chunk", "messageId": id,
                            "content": content,
                        })
                    })
                    .collect()
            }
            Body::Replied { id, parts, .. } => self.replied(id, parts),
            Body::Ran {
                call, how, shown, ..
            } => vec![self.ran(call, how, shown, read)],
            Body::Listed(_) => self.planned(entries(self.glance.list())),
            Body::Told { key, value, .. } if key == "plan" => self.steps(value),
            Body::Answered {
                value,
                assumed: true,
                ..
            } => asked
                .map(|ask| {
                    note(&format!(
                        "Assumed, and you can overturn it: {} **{}**",
                        ask.title,
                        ask.say(value)
                    ))
                })
                .into_iter()
                .collect(),
            body => told(body, read),
        }
    }

    /// A whole reply: the words the editor has not seen, then its calls.
    fn replied(&mut self, id: &ItemId, parts: &[Part]) -> Vec<Value> {
        let has = self
            .streamed
            .take()
            .filter(|(of, _)| of == id)
            .map(|(_, words)| words);
        let words: String = parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        if has.is_none() {
            // Of a turn from before, or of one whose words were never streamed.
            out.extend(parts.iter().filter_map(|part| match part {
                Part::Thinking { thinking, .. } if !thinking.trim().is_empty() => {
                    Some(chunk("agent_thought_chunk", id, thinking))
                }
                _ => None,
            }));
        }
        let (has, words) = (has.unwrap_or_default(), shown_of(&words));
        // Some of the words got lost on the way: all of them again, on a line of their own.
        let rest = words
            .strip_prefix(shown_of(&has))
            .map_or_else(|| format!("\n\n{words}"), str::to_owned);
        if !rest.trim().is_empty() {
            out.push(chunk("agent_message_chunk", id, &rest));
        }
        for call in calls(parts) {
            out.push(self.called(call));
        }
        out
    }

    fn called(&mut self, call: &Call) -> Value {
        let kind = kind_of(&call.input);
        self.calls.insert(call.id.clone(), kind == "execute");
        let about = summary(&call.input, &self.cwd);
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": call.id,
            "title": format!("{} {about}", call.name).trim_end(),
            "kind": kind,
            "status": "in_progress",
            "locations": self.places(&call.input),
            "rawInput": call.input,
        })
    }

    fn ran(&mut self, call: &CallId, how: &RunEnd, shown: &[Block], read: Read) -> Value {
        let is_command = self.calls.remove(call).unwrap_or(false);
        let content: Vec<Value> = shown
            .iter()
            .map(|block| self.shown(block, is_command, read))
            .collect();
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call,
            "status": if *how == RunEnd::Ok { "completed" } else { "failed" },
            "content": content,
        })
    }

    /// A block below a call: a change the editor draws itself, or content.
    fn shown(&self, block: &Block, is_command: bool, read: Read) -> Value {
        if let Block::Diff {
            file: Ref::File { path, .. },
            before,
            after,
            ..
        } = block
        {
            let text = |pile: &Option<PileId>| match pile {
                None => Some(None),
                Some(pile) => String::from_utf8(read(pile)?).ok().map(Some),
            };
            if let (Some(before), Some(after)) = (text(before), text(after)) {
                return json!({
                    "type": "diff", "path": resolve(&self.cwd, path),
                    "oldText": before, "newText": after.unwrap_or_default(),
                });
            }
        }
        json!({ "type": "content", "content": content_of(block, is_command, read) })
    }

    /// The files a call names, for an editor that follows along.
    fn places(&self, input: &Value) -> Vec<Value> {
        let mut found: Vec<Value> = Vec::new();
        let mut look = |at: &Value| {
            let path = ["path", "file_path"]
                .iter()
                .find_map(|key| at.get(key).and_then(Value::as_str));
            if let Some(path) = path {
                let line = ["from", "offset"]
                    .iter()
                    .find_map(|key| at.get(key).and_then(Value::as_u64));
                let place = json!({ "path": resolve(&self.cwd, path), "line": line });
                if !found.contains(&place) {
                    found.push(place);
                }
            }
        };
        look(input);
        let changes = input.get("changes").and_then(Value::as_array);
        changes.into_iter().flatten().for_each(&mut look);
        if input.get("ops").is_some() {
            for op in operations(input) {
                let inner = op.as_object().and_then(|op| op.values().next());
                inner.into_iter().for_each(&mut look);
            }
        }
        found
    }

    /// An agent's own plan, as its steps.
    fn steps(&mut self, value: &Value) -> Vec<Value> {
        let Ok(Block::Steps { steps }) = serde_json::from_value(value.clone()) else {
            return vec![];
        };
        let entries = steps
            .into_iter()
            .map(|step| {
                let status = match step.state {
                    StepState::Waiting => "pending",
                    StepState::Running => "in_progress",
                    StepState::Done | StepState::Failed | StepState::Dropped => "completed",
                };
                (step.label, "medium", status)
            })
            .collect();
        self.planned(entries)
    }

    /// Entries with their words, how urgent each is and how it stands.
    fn planned(&mut self, entries: Vec<(String, &str, &str)>) -> Vec<Value> {
        let entries: Vec<Value> = entries
            .into_iter()
            .map(|(content, priority, status)| {
                json!({ "content": content, "priority": priority, "status": status })
            })
            .collect();
        if entries == self.plan {
            return vec![];
        }
        self.plan.clone_from(&entries);
        vec![json!({ "sessionUpdate": "plan", "entries": entries })]
    }

    /// Everything that can be set, as the protocol has it. `now`: one that was just set.
    pub fn settings(&self, now: Option<(&str, &str)>) -> Vec<Value> {
        self.chosen
            .told_in(self.fields.clone())
            .iter()
            .filter_map(|field| {
                let FieldKind::Choice {
                    options,
                    many: false,
                    ..
                } = &field.is
                else {
                    return None;
                };
                let set = now
                    .filter(|(key, _)| *key == field.key)
                    .map(|(_, value)| value)
                    .or_else(|| field.now.as_ref()?.as_str());
                let mut all: Vec<Value> = options
                    .iter()
                    .map(|o| json!({ "value": o.value, "name": o.label, "description": o.help }))
                    .collect();
                if set.is_none() {
                    all.insert(
                        0,
                        json!({ "value": UNSET, "name": "Default", "description": "As the harness starts" }),
                    );
                }
                Some(json!({
                    "id": field.key,
                    "name": field.label,
                    "description": field.help,
                    "category": category(&field.key),
                    "type": "select",
                    "currentValue": set.unwrap_or(UNSET),
                    "options": all,
                }))
            })
            .collect()
    }
}

fn category(key: &str) -> &str {
    use crate::session::options::{EFFORT, MODE, TIER};
    match key {
        TIER => "model",
        EFFORT => "thought_level",
        MODE => "mode",
        other => other,
    }
}

fn chunk(kind: &str, item: &ItemId, text: &str) -> Value {
    json!({
        "sessionUpdate": kind, "messageId": item,
        "content": { "type": "text", "text": text },
    })
}

/// The words of a reply without the empty lines that some models begin with.
fn shown_of(words: &str) -> &str {
    words.trim_start()
}

/// Something this program says itself.
pub(super) fn note(text: &str) -> Value {
    chunk("agent_message_chunk", &ItemId::fresh(), text)
}

/// A file that is given to the person.
fn handed(content: &Value) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "messageId": ItemId::fresh(), "content": content })
}

/// The list as a plan: what this session does, and what its children do.
fn entries(list: &List) -> Vec<(String, &'static str, &'static str)> {
    let items = list.items().iter();
    let ours = items.filter(|item| item.owner != Owner::Team);
    ours.map(entry).collect()
}

/// An entry of the list, in the protocol's few words.
fn entry(item: &Item) -> (String, &'static str, &'static str) {
    let text = item.text();
    let priority = match item.add.rank.number() {
        0..=3 => "high",
        4..=6 => "medium",
        _ => "low",
    };
    let (text, status) = match item.stage {
        Stage::New => (text.to_owned(), "pending"),
        Stage::Going => (text.to_owned(), "in_progress"),
        Stage::Complete | Stage::Verified => (text.to_owned(), "completed"),
        // It has no word for these.
        Stage::Errored => (format!("{text} (errored)"), "pending"),
        Stage::Cancelled | Stage::Given => (format!("{text} ({})", item.stage.word()), "completed"),
    };
    (text, priority, status)
}

fn say_blocks(blocks: &[Block]) -> String {
    let words: Vec<String> = blocks.iter().map(|b| markdown(b, false)).collect();
    words.join("\n\n")
}

/// What a call does, by what it was given: tools are not known here by name.
fn kind_of(input: &Value) -> &'static str {
    let has = |keys: &[&str]| keys.iter().any(|key| input.get(key).is_some());
    let ops = |key: &str| {
        input.get("ops").is_some() && operations(input).iter().all(|op| op.get(key).is_some())
    };
    if has(&["run", "command", "job"]) {
        "execute"
    } else if has(&["changes", "old_string", "new_string", "content"]) {
        "edit"
    } else if has(&["fetch", "url", "search"]) {
        "fetch"
    } else if ops("find") || ops("ask") || has(&["pattern", "query"]) {
        "search"
    } else if has(&["ops", "path", "file_path"]) {
        "read"
    } else {
        "other"
    }
}

/// Where a file is that was given to the person, for an editor on the same machine to open.
fn link_of(block: &Block) -> Option<Value> {
    let Block::File {
        file: Ref::File { path, .. },
        len,
        ..
    } = block
    else {
        return None;
    };
    let uri = url::Url::from_file_path(path).ok()?;
    let name = Path::new(path).file_name()?.to_string_lossy();
    Some(json!({ "type": "resource_link", "uri": uri.as_str(), "name": name, "size": len }))
}

/// A block as the protocol's content. What a command printed keeps its lines.
pub(super) fn content_of(block: &Block, is_command: bool, read: Read) -> Value {
    if let Block::Image { pile, .. } = block
        && let Some(bytes) = read(pile)
        && let Some(media) = media_type(&bytes)
    {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        return json!({ "type": "image", "mimeType": media, "data": data });
    }
    let words = || json!({ "type": "text", "text": markdown(block, is_command) });
    link_of(block).unwrap_or_else(words)
}

/// A block as Markdown.
pub(super) fn markdown(block: &Block, is_command: bool) -> String {
    match block {
        Block::Text { text } if !is_command => text.clone(),
        Block::Text { text } => fenced(text, ""),
        Block::Code { text, lang, .. } => fenced(text, lang.as_deref().unwrap_or_default()),
        Block::Table { .. } => fenced(&block.say(), ""),
        other => other.say(),
    }
}

/// `text` between fences that nothing in it closes.
fn fenced(text: &str, lang: &str) -> String {
    let longest = text
        .lines()
        .map(|line| line.trim_start().chars().take_while(|c| *c == '`').count())
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{lang}\n{}\n{fence}", text.trim_end_matches('\n'))
}
