//! A model's replies: their words as they come, and then the whole of each. The whole one counts:
//! where the words on their way were something else, they are marked as void and it is told anew.

use std::collections::BTreeMap;

use serde_json::json;

use crate::agui::OURS;
use crate::agui::event::{Event as Told, Kind, Object, Role};
use crate::harness::{Delta, DeltaOf};
use crate::session::event::Part;
use crate::session::ids::ItemId;

#[derive(Debug, Default)]
pub(super) struct Replies {
    all: BTreeMap<ItemId, Writing>,
}

/// One reply on its way.
#[derive(Debug, Default)]
struct Writing {
    text: Stretch,
    thinking: Stretch,
}

/// Its words of one kind.
#[derive(Debug, Default)]
struct Stretch {
    told: String,
    is_open: bool,
    /// The messages that were ended before this one.
    before: u32,
}

impl Replies {
    pub(super) fn is_writing(&self) -> bool {
        let is_open = |one: &Writing| one.text.is_open || one.thinking.is_open;
        self.all.values().any(is_open)
    }

    pub(super) fn word(&mut self, delta: &Delta) -> Vec<Told> {
        let mut out = Vec::new();
        let reply = self.all.entry(delta.item.clone()).or_default();
        match &delta.of {
            DeltaOf::Thinking(words) => reply.thinking.say(&thought(&delta.item), words, &mut out),
            DeltaOf::Text(words) => {
                // Blank lines before the first word are nothing to look at yet.
                let words = if reply.text.told.is_empty() {
                    words.trim_start()
                } else {
                    words
                };
                if !words.is_empty() {
                    reply
                        .thinking
                        .end(&thought(&delta.item), End::Whole, &mut out);
                    reply.text.say(&spoken(&delta.item), words, &mut out);
                }
            }
            DeltaOf::Again(why) => reply.take_back(&delta.item, why, &mut out),
        }
        out
    }

    /// The whole reply `item`: the message that its calls belong to, and what is still to be told.
    pub(super) fn whole(&mut self, item: &ItemId, parts: &[Part]) -> (String, Vec<Told>) {
        let mut out = Vec::new();
        let mut reply = self.all.remove(item).unwrap_or_default();
        let thoughts = parts.iter().filter_map(|part| match part {
            Part::Thinking { thinking, .. } if !thinking.trim().is_empty() => Some(&**thinking),
            _ => None,
        });
        let thoughts: Vec<&str> = thoughts.collect();
        let words = parts.iter().filter_map(|part| match part {
            Part::Text { text } if !text.trim().is_empty() => Some(&**text),
            _ => None,
        });
        let words = words.collect::<Vec<_>>().join("\n\n");
        reply
            .thinking
            .complete(&thought(item), &thoughts.join("\n\n"), &mut out);
        reply
            .text
            .complete(&spoken(item), words.trim_start(), &mut out);
        (reply.text.name(&spoken(item)), out)
    }

    /// End what is on its way: nobody goes on with it in this run.
    pub(super) fn cut(&mut self) -> Vec<Told> {
        let mut out = Vec::new();
        for (item, reply) in &mut self.all {
            reply.take_back(item, "", &mut out);
        }
        out
    }
}

impl Writing {
    fn take_back(&mut self, item: &ItemId, why: &str, out: &mut Vec<Told>) {
        self.thinking.end(&thought(item), End::Void(why), out);
        self.text.end(&spoken(item), End::Void(why), out);
    }
}

/// How words come to an end.
#[derive(Clone, Copy)]
enum End<'a> {
    Whole,
    /// They do not count, with the reason where there is one to tell.
    Void(&'a str),
}

impl End<'_> {
    fn marks(self) -> Option<Object> {
        let marks = match self {
            Self::Whole => return None,
            Self::Void("") => json!({ "void": true }),
            Self::Void(why) => json!({ "void": true, "why": why }),
        };
        Some(Object::from_iter([(OURS.to_owned(), marks)]))
    }
}

/// What makes the messages of one kind.
struct Way {
    id: String,
    role: Role,
}

fn spoken(item: &ItemId) -> Way {
    Way {
        id: item.to_string(),
        role: Role::Assistant,
    }
}

fn thought(item: &ItemId) -> Way {
    Way {
        id: format!("{item}.thought"),
        role: Role::Reasoning,
    }
}

impl Way {
    fn start(&self, message_id: String) -> Vec<Told> {
        if self.role == Role::Reasoning {
            let span = Kind::ReasoningStart {
                message_id: message_id.clone(),
            };
            let role = self.role;
            vec![
                span.into(),
                Kind::ReasoningMessageStart { message_id, role }.into(),
            ]
        } else {
            let (role, name) = (self.role, None);
            vec![
                Kind::TextMessageStart {
                    message_id,
                    role,
                    name,
                }
                .into(),
            ]
        }
    }

    fn words(&self, message_id: String, delta: String) -> Told {
        if self.role == Role::Reasoning {
            Kind::ReasoningMessageContent { message_id, delta }.into()
        } else {
            Kind::TextMessageContent { message_id, delta }.into()
        }
    }

    fn end(&self, message_id: String, how: End<'_>) -> Vec<Told> {
        let metadata = how.marks();
        let ended = |kind: Kind| Told {
            metadata,
            ..kind.into()
        };
        if self.role == Role::Reasoning {
            let span = Kind::ReasoningEnd {
                message_id: message_id.clone(),
            };
            vec![ended(Kind::ReasoningMessageEnd { message_id }), span.into()]
        } else {
            vec![ended(Kind::TextMessageEnd { message_id })]
        }
    }
}

impl Stretch {
    fn name(&self, way: &Way) -> String {
        match self.before {
            0 => way.id.clone(),
            before => format!("{}~{}", way.id, before + 1),
        }
    }

    fn begin(&mut self, way: &Way, out: &mut Vec<Told>) {
        if !std::mem::replace(&mut self.is_open, true) {
            out.extend(way.start(self.name(way)));
        }
    }

    fn say(&mut self, way: &Way, words: &str, out: &mut Vec<Told>) {
        if words.is_empty() {
            return;
        }
        self.begin(way, out);
        self.told.push_str(words);
        out.push(way.words(self.name(way), words.to_owned()));
    }

    /// End it. One that is void is followed by another, under another name.
    fn end(&mut self, way: &Way, how: End<'_>, out: &mut Vec<Told>) {
        let id = self.name(way);
        if matches!(how, End::Void(_)) && !self.told.is_empty() {
            self.before += 1;
            self.told.clear();
        }
        if std::mem::take(&mut self.is_open) {
            out.extend(way.end(id, how));
        }
    }

    /// Bring it to `whole`. It is ended here even where it was before: only now is it known what
    /// reply it belongs to.
    fn complete(&mut self, way: &Way, whole: &str, out: &mut Vec<Told>) {
        if let Some(rest) = whole.strip_prefix(&*self.told) {
            if !whole.is_empty() {
                self.begin(way, out);
            }
            self.say(way, rest, out);
        } else {
            self.end(way, End::Void(""), out);
            self.say(way, whole, out);
        }
        self.end(way, End::Whole, out);
    }
}
