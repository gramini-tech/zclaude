//! A model's replies: their words as they come, and then the whole of each. The whole one counts:
//! where the words on their way were something else, they are marked as void and it is told anew.

use std::collections::BTreeMap;

use serde_json::json;

use crate::agui::OURS;
use crate::agui::event::{Event as Told, Kind, Object, Role};
use crate::session::event::{Call, Part, calls};
use crate::session::ids::{CallId, ItemId};
use crate::session::live::{Delta, DeltaOf};

mod calls;

use calls::{Calls, Voids};

#[derive(Debug, Default)]
pub(super) struct Replies {
    all: BTreeMap<ItemId, Writing>,
    voids: Voids,
}

/// One reply on its way.
#[derive(Debug, Default)]
struct Writing {
    text: Stretch,
    thinking: Stretch,
    calls: Calls,
}

/// A whole reply.
pub(super) struct Came {
    /// The message that its calls belong to.
    pub(super) message: String,
    /// What was still to be told of it.
    pub(super) told: Vec<Told>,
    /// Those of its calls that were not told while they were written.
    pub(super) untold: Vec<Call>,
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
        let is_open =
            |one: &Writing| one.text.is_open || one.thinking.is_open || !one.calls.is_empty();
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
            DeltaOf::Call(called) => {
                let (thought, spoken) = (thought(&delta.item), spoken(&delta.item));
                reply.thinking.end(&thought, End::Whole, &mut out);
                reply.text.end(&spoken, End::Whole, &mut out);
                let message = reply.text.name(&spoken);
                out.push(reply.calls.begin(called, message, &self.voids));
            }
            DeltaOf::Input(input) => out.extend(reply.calls.say(input)),
            DeltaOf::Again(why) => reply.take_back(&delta.item, why, &mut self.voids, &mut out),
        }
        out
    }

    /// What the call of that id is told as.
    pub(super) fn call(&self, id: &CallId) -> String {
        self.voids.name(id)
    }

    /// The whole reply `item`.
    pub(super) fn whole(&mut self, item: &ItemId, parts: &[Part]) -> Came {
        let mut out = Vec::new();
        let mut reply = self.all.remove(item).unwrap_or_default();
        let (thoughts, words) = said_in(parts);
        let way = thought(item);
        reply.thinking.complete(&way, &thoughts, &mut out);
        let words = words.trim_start();
        if !words.starts_with(&*reply.text.told) {
            // Its calls hang on the message that is void now.
            reply.take_back(item, "", &mut self.voids, &mut out);
        }
        reply.text.complete(&spoken(item), words, &mut out);
        let untold = calls(parts).filter(|call| !reply.calls.whole(call, &mut out));
        let untold = untold.cloned().collect();
        reply.calls.void("", &mut self.voids, &mut out);
        Came {
            untold,
            message: reply.text.name(&spoken(item)),
            told: out,
        }
    }

    /// End what is on its way: nobody goes on with it in this run.
    pub(super) fn cut(&mut self) -> Vec<Told> {
        let mut out = Vec::new();
        for (item, reply) in &mut self.all {
            reply.take_back(item, "", &mut self.voids, &mut out);
        }
        out
    }
}

/// What a reply thinks and what it says.
fn said_in(parts: &[Part]) -> (String, String) {
    let thoughts = parts.iter().filter_map(|part| match part {
        Part::Thinking { thinking, .. } if !thinking.trim().is_empty() => Some(&**thinking),
        _ => None,
    });
    let words = parts.iter().filter_map(|part| match part {
        Part::Text { text } if !text.trim().is_empty() => Some(&**text),
        _ => None,
    });
    let (thoughts, words): (Vec<_>, Vec<_>) = (thoughts.collect(), words.collect());
    (thoughts.join("\n\n"), words.join("\n\n"))
}

impl Writing {
    fn take_back(&mut self, item: &ItemId, why: &str, voids: &mut Voids, out: &mut Vec<Told>) {
        self.thinking.void(&thought(item), why, out);
        if !self.calls.is_empty() {
            // What follows is another message, whether this one had words or not.
            self.text.begin(&spoken(item), out);
            self.calls.void(why, voids, out);
        }
        self.text.void(&spoken(item), why, out);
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

    fn end(&mut self, way: &Way, how: End<'_>, out: &mut Vec<Told>) {
        if std::mem::take(&mut self.is_open) {
            out.extend(way.end(self.name(way), how));
        }
    }

    /// What was told of it does not count: what comes now is another message, under another name.
    fn void(&mut self, way: &Way, why: &str, out: &mut Vec<Told>) {
        if !self.told.is_empty() {
            // It may have been ended as good.
            self.begin(way, out);
        }
        if self.is_open {
            self.end(way, End::Void(why), out);
            self.before += 1;
            self.told.clear();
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
            self.void(way, "", out);
            self.say(way, whole, out);
        }
        self.end(way, End::Whole, out);
    }
}
