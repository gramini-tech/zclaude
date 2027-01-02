//! What happened in a session, one JSON line each. Written once, never changed; a kind this
//! version does not know is kept and passed on.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ask::Ask;
use super::block::{Block, Unknown};
use super::fleet::{Begun, Peer};
use super::ground::Laid;
use super::ids::{AskId, CallId, ItemId, PileId, RequestId, SessionId};
use super::list::ListChange;
use super::word::Word;
use crate::providers::keyed::models::Used;

/// The version of these lines, in every log's first one. It rises only when an old reader would
/// take a line for something it is not; new kinds and fields do not raise it.
pub const FORMAT: u32 = 1;

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// From 1, without gaps.
    pub seq: u64,
    pub at_ms: u64,
    /// How long a finished piece of work took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(flatten)]
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Body {
    /// Always the first line, and there only.
    Opened(Opened),
    /// A frozen prefix: what every request until the next one starts with.
    Window {
        system: PileId,
        tools: PileId,
        /// The messages it opens with, taken over from the window before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carried: Option<PileId>,
        /// The last event that is in `carried`.
        #[serde(default)]
        upto: u64,
    },
    /// The conversation up to here was folded up; its harness goes on with this in its place.
    Folded {
        summary: String,
    },
    /// The conversation is being folded up, until the next window. `off`: nothing came of it.
    Folding {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        off: bool,
    },
    Said {
        id: ItemId,
        by: Author,
        content: Vec<Block>,
    },
    /// A model's whole reply, logged before any of its calls starts. Which account answered, and what
    /// was asked in vain before it, is in the router's ledger under `request`.
    Replied {
        id: ItemId,
        /// The last event its request held. What was said between that and this reply is read by
        /// the next request, so the same log always gives the same requests.
        upto: u64,
        parts: Vec<Part>,
        stop: Stop,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<Kept>,
        /// What its provider counted for it, where it said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        used: Option<Box<Counted>>,
    },
    Ran {
        call: CallId,
        how: RunEnd,
        /// What the model and the surfaces see.
        shown: Vec<Block>,
        /// All of it, when `shown` is a part.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full: Option<PileId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        touched: Vec<Touched>,
    },
    /// Lines `from..from+len` (bytes) of another harness's own transcript, read by that harness.
    Seen {
        from: u64,
        len: u32,
    },
    Asked(Ask),
    /// By a person, or by the harness that went on with its recommendation (`assumed`).
    Answered {
        ask: AskId,
        by: Author,
        value: Value,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        assumed: bool,
    },
    Listed(Listed),
    /// To remember; the house makes it a file.
    Noted {
        id: ItemId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<String>,
    },
    /// A wake to come. With `check`, the model wakes only if that command exits 0.
    Later(Later),
    Woke {
        later: ItemId,
        late_ms: u64,
        result: WakeResult,
    },
    /// The session wants the person to know this wherever they are. Nothing waits for them.
    Rang(Word),
    /// The conversation goes on from just before event `to`; what came after it stays readable.
    Rewound {
        to: u64,
        /// The files that were put back.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        touched: Vec<Touched>,
        /// The files that were not, each with the reason.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<String>,
    },
    /// A fact the model was told, so that it is told again only when it changes.
    Told {
        key: String,
        /// What is the case now; nothing, when it is something to say once.
        value: Value,
        /// The harness's words; empty when there was nothing to say.
        text: String,
        /// What somebody else wrote and it is about, such as a file's changed lines: data, never
        /// an instruction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quoted: Option<String>,
    },
    /// The harness's options changed.
    Set {
        values: std::collections::BTreeMap<String, Value>,
    },
    /// The harness itself answered a line of the person's that began with `/`. No model reads it.
    Shown {
        /// That of the line, which is no item of the conversation.
        id: ItemId,
        asked: String,
        blocks: Vec<Block>,
    },
    /// A turn ended, with everything that was said for it.
    Ended {
        said: Vec<ItemId>,
        how: TurnEnd,
    },
    /// The session is over: nothing more will be done in it.
    Closed,
    #[serde(untagged)]
    Other(Unknown),
}

/// The tokens of one reply, and the model that they are of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted {
    pub model: String,
    #[serde(flatten)]
    pub tokens: Used,
}

/// Where a plan's own program keeps the conversation up to a reply that it gave, so that it can go
/// on from there and the provider's cache holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// The plan.
    pub by: String,
    /// The conversation there, and the reply in it.
    pub session: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub format: u32,
    pub version: String,
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    /// The session a person talks to; a child's is its parent's.
    pub root: SessionId,
    /// The session whose work this one goes on with, on another harness or account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<SessionId>,
    pub machine: String,
    pub cwd: PathBuf,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// The container image it works in; without one it works on the machine itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The `PATH` of the terminal that opened it on this machine: its commands find the same programs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Another main agent of the fleet started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begun: Option<Begun>,
    /// Its conversation in the inbox, where that was begun by the session whose work it goes on with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// What its machine did in the folder before it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub laid: Option<Box<Laid>>,
}

impl Opened {
    /// One of its own on this machine; what else is known of it is filled in by who opens it.
    #[must_use]
    pub fn here(id: SessionId, harness: &str, cwd: PathBuf) -> Self {
        Self {
            format: FORMAT,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            root: id.clone(),
            id,
            parent: None,
            moved_from: None,
            machine: crate::model::router_state::hostname(),
            cwd,
            harness: harness.to_owned(),
            profile: None,
            tier: None,
            image: None,
            path: None,
            begun: None,
            room: None,
            laid: None,
        }
    }

    /// What goes on with its work, in the same folder and container.
    #[must_use]
    pub fn again(&self, id: SessionId, harness: &str) -> Self {
        Self {
            image: self.image.clone(),
            path: self.path.clone(),
            begun: self.begun.clone(),
            room: Some(self.room.clone().unwrap_or_else(|| self.root.0.clone())),
            ..Self::here(id, harness, self.cwd.clone())
        }
    }

    /// The `PATH` for its commands: a container has its own.
    #[must_use]
    pub fn terminal_path(&self) -> Option<String> {
        self.path.clone().filter(|_| self.image.is_none())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Author {
    /// The person, and the surface they used.
    Owner {
        at: String,
    },
    Session {
        session: SessionId,
    },
    /// The main agent of another session of the fleet, which leads nobody here.
    Peer(Peer),
    Harness,
}

impl Author {
    /// Whether its words are the user's to a session that `parent` started, or nobody did.
    #[must_use]
    pub fn leads(&self, parent: Option<&SessionId>) -> bool {
        match self {
            Self::Owner { .. } => true,
            Self::Session { session } => parent == Some(session),
            Self::Peer(_) | Self::Harness => false,
        }
    }
}

/// A piece of a model's reply. `Thinking` is opaque: it goes back to the provider that wrote it
/// exactly as it came.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    /// `ToolUse` on the wire.
    #[serde(rename = "tool_use")]
    Call(Call),
    #[serde(untagged)]
    Other(Unknown),
}

impl Part {
    /// What a reply says in words, piece by piece.
    #[must_use]
    pub fn texts(reply: &[Self]) -> Vec<&str> {
        let texts = reply.iter().filter_map(|part| match part {
            Self::Text { text } => Some(text.trim()),
            _ => None,
        });
        texts.filter(|text| !text.is_empty()).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: CallId,
    pub name: String,
    pub input: Value,
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// It wants its calls run.
    Calls,
    Done,
    /// The output limit.
    Length,
    /// You stopped it: the text so far, without its calls.
    Cut,
    /// The provider paused it; the same conversation is sent again.
    Paused,
    TooLong,
    Refused,
    /// Nothing but reasoning, or nothing at all.
    Empty,
    /// Calls written out as text: nothing of them ran.
    Written,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEnd {
    Ok,
    /// It ran and failed, with a command's exit code.
    Failed {
        exit: Option<i32>,
    },
    /// Refused by the person, a hook or the fence; the reason.
    Denied(String),
    Stopped,
    TimedOut,
    /// It was running when its worker ended: nobody knows what it did.
    Unknown,
}

/// A file a call changed: its path from the session's folder, and what it was before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touched {
    pub path: String,
    pub before: Was,
    pub after: Was,
}

/// What a file was at some moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Was {
    Absent,
    Kept(PileId),
    /// It was there, and its bytes were not kept: too large, or one of too many.
    Lost,
}

/// Something said of an item of the list, or of one on the list of a session that works with this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub item: ItemId,
    pub change: ListChange,
    /// Who decided it; nobody named: the session itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Author>,
    /// Of another session's item: the event of its log that this is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<u64>,
}

/// How far an item's evidence reaches, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Compiles,
    Checked,
    Ran,
    Observed,
    Released,
}

/// A wake that a session asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Later {
    /// What is said then has the same id, so that it is said once.
    pub id: ItemId,
    /// The time it is due (the event's own time is when it was asked for).
    pub due_ms: u64,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// How often the check is run, from `due_ms` on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<u64>,
    /// It is one of several that come one after the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Again>,
}

/// How a wake comes again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Again {
    /// A time (`5m`) or a crontab line, as it was asked for.
    pub every: String,
    /// No more of them after this.
    pub until_ms: u64,
}

impl Later {
    /// The name that all of those have in common that come one after the other: `w3` of `w3.2`.
    #[must_use]
    pub fn series(&self) -> &str {
        let id = self.id.as_str();
        id.split_once('.').map_or(id, |(series, _)| series)
    }
}

/// What came of a wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeResult {
    /// Its turn found nothing to do.
    Nothing,
    Progress,
    Done,
    Blocked,
    NeedsYou,
    /// It was called off before it was due.
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Done,
    Stopped,
    Refused,
    Failed(Fault),
}

/// Why something did not work, and what the person can do about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{what}")]
pub struct Fault {
    pub what: String,
    /// What to do; empty when there is nothing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub next: String,
    /// When it may work again, such as a limit's reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again_ms: Option<u64>,
}

impl Fault {
    #[must_use]
    pub fn new(what: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            next: String::new(),
            again_ms: None,
        }
    }

    #[must_use]
    pub fn with_next(mut self, next: impl Into<String>) -> Self {
        self.next = next.into();
        self
    }
}

impl Body {
    /// What the session itself says of one of its items.
    #[must_use]
    pub fn listed(item: impl Into<ItemId>, change: ListChange) -> Self {
        Self::Listed(Listed {
            item: item.into(),
            change,
            by: None,
            heard: None,
        })
    }

    /// How the turn that `item` was said in has ended, when this says so. A line that the harness
    /// answered itself has no turn, and is over with its answer.
    #[must_use]
    pub fn end_of(&self, item: &ItemId) -> Option<&TurnEnd> {
        match self {
            Self::Ended { said, how } if said.contains(item) => Some(how),
            Self::Shown { id, .. } if id == item => Some(&TurnEnd::Done),
            _ => None,
        }
    }

    /// Whether it must be on the disk before anything follows from it: what a person said or
    /// decided, and what a model answered.
    #[must_use]
    pub const fn must_last(&self) -> bool {
        matches!(
            self,
            Self::Opened(_)
                | Self::Said { .. }
                | Self::Replied { .. }
                | Self::Asked(_)
                | Self::Answered { .. }
        )
    }
}

/// The calls in a reply, in order.
pub fn calls(parts: &[Part]) -> impl Iterator<Item = &Call> {
    parts.iter().filter_map(|part| match part {
        Part::Call(call) => Some(call),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::list::Added;
    use serde_json::json;

    fn event(body: Body) -> Event {
        Event {
            seq: 4,
            at_ms: 1000,
            ms: Some(5),
            body,
        }
    }

    fn of_items() -> [Body; 2] {
        let done = ListChange::done("c".into(), Level::Ran);
        let heard = Listed {
            item: "a/i2".into(),
            change: ListChange::Add(Added::new("x")),
            by: Some(Author::Harness),
            heard: Some(7),
        };
        [Body::listed("i1", done), Body::Listed(heard)]
    }

    fn of_every_kind() -> Vec<Body> {
        let owner = Author::Owner {
            at: "terminal".into(),
        };
        vec![
            Body::Opened(Opened {
                format: FORMAT,
                version: "1".into(),
                id: "s".into(),
                parent: None,
                root: "s".into(),
                moved_from: None,
                machine: "m".into(),
                cwd: "/w".into(),
                harness: "native".into(),
                profile: Some("work".into()),
                tier: None,
                image: None,
                path: None,
                begun: None,
                room: None,
                laid: None,
            }),
            Body::Window {
                system: "a".into(),
                tools: "b".into(),
                carried: None,
                upto: 0,
            },
            Body::Said {
                id: "i".into(),
                by: owner.clone(),
                content: vec![Block::text("line\nline")],
            },
            Body::Replied {
                id: "r".into(),
                upto: 3,
                parts: vec![
                    Part::Thinking {
                        thinking: "t".into(),
                        signature: "zai:x".into(),
                    },
                    Part::Call(Call {
                        id: "c".into(),
                        name: "look".into(),
                        input: json!({"ops":[]}),
                    }),
                ],
                stop: Stop::Calls,
                request: Some("q".into()),
                kept: None,
                used: None,
            },
            Body::Ran {
                call: "c".into(),
                how: RunEnd::Failed { exit: Some(2) },
                shown: vec![],
                full: Some("12".into()),
                touched: vec![Touched {
                    path: "a".into(),
                    before: Was::Absent,
                    after: Was::Kept("h".into()),
                }],
            },
            Body::Seen { from: 0, len: 9 },
            Body::Answered {
                ask: "a".into(),
                by: owner,
                value: json!("x"),
                assumed: true,
            },
            Body::Later(Later {
                id: "l".into(),
                due_ms: 9,
                prompt: "p".into(),
                check: None,
                every_ms: None,
                again: None,
            }),
            Body::Rewound {
                to: 2,
                touched: vec![],
                left: vec!["a: changed since".into()],
            },
            Body::Folding { off: false },
            Body::Folding { off: true },
            Body::Told {
                key: "date".into(),
                value: json!("2026-12-24"),
                text: "x".into(),
                quoted: Some("y".into()),
            },
            Body::Ended {
                said: vec!["i".into()],
                how: TurnEnd::Failed(Fault::new("no account")),
            },
            Body::Closed,
        ]
    }

    #[test]
    fn every_kind_is_one_line_and_comes_back_as_it_went() {
        for body in of_every_kind().into_iter().chain(of_items()) {
            let event = event(body);
            let line = serde_json::to_string(&event).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(
                serde_json::from_str::<Event>(&line).unwrap(),
                event,
                "{line}"
            );
        }
    }

    #[test]
    fn a_kind_from_a_newer_version_passes_through_unchanged() {
        let line = json!({"seq":9,"at_ms":1,"event":"dreamt","of":["sheep"],"depth":2});
        let event: Event = serde_json::from_value(line.clone()).unwrap();
        assert!(matches!(event.body, Body::Other(_)));
        assert_eq!(serde_json::to_value(&event).unwrap(), line);
    }

    #[test]
    fn a_reply_keeps_the_providers_own_spelling() {
        let part = json!({"type":"tool_use","id":"c","name":"look","input":{"b":1,"a":2}});
        let read: Part = serde_json::from_value(part.clone()).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), part.to_string());
        assert_eq!(calls(&[read]).count(), 1);
    }
}
