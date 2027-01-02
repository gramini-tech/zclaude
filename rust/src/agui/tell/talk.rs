//! Each event of a log in the stream: as a message or a call where the standard has one for it,
//! else as an activity with all its fields and its plain words.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use super::parts::{called, marks_of, name_of, object, ran, said, show, show_all, show_with};
use super::reply::Replies;
use super::stream::Stream;
use crate::agui::OURS;
use crate::agui::event::{Content, Kind, Object};
use crate::agui::patch::Operation;
use crate::agui::words;
use crate::session::ask::{Ask, form};
use crate::session::block::Block;
use crate::session::event::{Body, Event, Part, TurnEnd, calls};
use crate::session::ids::{AskId, CallId, ItemId};
use crate::session::list::List;
use crate::session::live::Delta;

#[derive(Debug, Default)]
pub(super) struct Talk {
    pub(super) replies: Replies,
    /// The calls that nobody has answered.
    calls: BTreeSet<CallId>,
    /// Every question that was told.
    asks: BTreeMap<AskId, Ask>,
    /// The events that went back: one that goes back to one of them undoes it.
    rewinds: BTreeSet<u64>,
    /// The questions that were asked before anything was told, each with its event.
    asked: BTreeMap<AskId, Event>,
}

impl Talk {
    pub(super) fn word(&mut self, delta: &Delta, stream: &mut Stream) {
        for told in self.replies.word(delta) {
            stream.say(told);
        }
    }

    /// Keep what has to be known of an event that is not told.
    pub(super) fn past(&mut self, event: &Event) {
        match &event.body {
            Body::Asked(ask) => {
                self.asked.insert(ask.id.clone(), event.clone());
            }
            Body::Answered { ask, .. } => {
                self.asked.remove(ask);
            }
            Body::Rewound { .. } => {
                self.rewinds.insert(event.seq);
            }
            _ => {}
        }
    }

    /// `calls` were begun before anything was told.
    pub(super) fn still_run<'a>(&mut self, calls: impl Iterator<Item = &'a CallId>) {
        self.calls.extend(calls.cloned());
    }

    /// The questions among those events that nobody had answered, the oldest first.
    pub(super) fn still_asked(&mut self) -> Vec<Event> {
        let asked = std::mem::take(&mut self.asked).into_values();
        let mut asked: Vec<Event> = asked.collect();
        asked.sort_by_key(|event| event.seq);
        asked
    }

    pub(super) fn event(&mut self, event: &Event, list: &List, stream: &mut Stream) {
        match &event.body {
            Body::Window { .. } => {}
            Body::Said { id, by, content } => said(id, by, content, stream),
            Body::Replied { id, parts, .. } => self.replied(event, id, parts, stream),
            Body::Ran { call, .. } => {
                self.calls.remove(call);
                ran(event, self.replies.call(call), stream);
            }
            Body::Asked(ask) => {
                self.asks.insert(ask.id.clone(), ask.clone());
                let fields = object(json!(ask));
                show(
                    &name_of(&ask.id),
                    "asked",
                    fields,
                    &form::words(ask),
                    stream,
                );
            }
            Body::Answered { ask, .. } if self.asks.contains_key(ask) => {
                self.answered(event, stream);
            }
            Body::Ended { how, .. } => {
                self.leave_nothing_open(stream);
                if *how != TurnEnd::Done {
                    show_all(event, &words::end(how), stream);
                }
            }
            Body::Rewound { to, .. } => {
                let undoes = self.rewinds.contains(to);
                self.rewinds.insert(event.seq);
                let more = Object::from_iter([("undoes".to_owned(), undoes.into())]);
                show_with(event, more, &words::back(&event.body, undoes), stream);
            }
            body => show_all(event, &words::say(body, list), stream),
        }
    }

    fn replied(&mut self, event: &Event, id: &ItemId, parts: &[Part], stream: &mut Stream) {
        let came = self.replies.whole(id, parts);
        let marks = marks_of(event, parts);
        for told in came.told {
            let ends = matches!(
                told.is,
                Kind::TextMessageEnd { .. }
                    | Kind::ReasoningMessageEnd { .. }
                    | Kind::ToolCallEnd { .. }
            );
            if ends && told.metadata.is_none() {
                stream.mark(told.is, marks.clone());
            } else {
                stream.say(told);
            }
        }
        for call in &came.untold {
            let name = self.replies.call(&call.id);
            called(call, (&name, &came.message), marks.clone(), stream);
        }
        self.calls.extend(calls(parts).map(|call| call.id.clone()));
        let unknown = parts.iter().filter_map(|part| match part {
            Part::Other(unknown) => Some(unknown.clone()),
            _ => None,
        });
        for (n, unknown) in unknown.enumerate() {
            let say = Block::Other(unknown.clone()).say();
            show(&format!("{id}.part{n}"), "part", unknown, &say, stream);
        }
    }

    fn answered(&self, event: &Event, stream: &mut Stream) {
        let Body::Answered {
            ask: id,
            by,
            value,
            assumed,
        } = &event.body
        else {
            return;
        };
        let Some(ask) = self.asks.get(id) else { return };
        let say = format!("{} ({})", ask.say(value), words::answerer(by, *assumed));
        let value = json!({
            "by": by, "value": value, "assumed": assumed, "say": say,
            "seq": event.seq, "at_ms": event.at_ms,
        });
        let path = "/answer".to_owned();
        stream.say(Kind::ActivityDelta {
            message_id: name_of(id),
            activity_type: format!("{OURS}.asked"),
            patch: vec![Operation::Add { path, value }],
        });
    }

    /// A turn is over: a call that nobody has answered will not be.
    pub(super) fn leave_nothing_open(&mut self, stream: &mut Stream) {
        for call in std::mem::take(&mut self.calls) {
            let call = self.replies.call(&call);
            let result = Kind::ToolCallResult {
                message_id: format!("{call}.none"),
                tool_call_id: call,
                content: Content::Words(String::new()),
            };
            stream.mark(result, json!({ "how": "unknown" }));
        }
    }

    /// End the words that are on their way.
    pub(super) fn cut(&mut self, stream: &mut Stream) {
        for told in self.replies.cut() {
            stream.say(told);
        }
    }
}
