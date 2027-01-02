//! One post of the chat between a person and the main agents. It never changes: what is edited,
//! read or answered is said by a post of its own, so two copies are put together by having both.

use serde::{Deserialize, Serialize};

use crate::agui::OURS;
use crate::agui::event::{Interrupt, Message, Object, VERSION};
use crate::session::block::Block;
use crate::session::ground::Laid;
use crate::session::ids::{PileId, SessionId};
pub use crate::session::ids::{PostId, RoomId};
pub use crate::session::word::{How, PaperKind, Quote, Source};

/// Before the id of a group.
const GROUP: &str = "group-";

impl RoomId {
    #[must_use]
    pub fn is_group(&self) -> bool {
        self.0.starts_with(GROUP)
    }

    /// That of a group which is made now.
    #[must_use]
    pub fn of_group(name: &str) -> Self {
        Self(format!("{GROUP}{name}"))
    }
}

impl PostId {
    /// The post of a question.
    #[must_use]
    pub fn of_ask(ask: &str) -> Self {
        Self(format!("ask.{ask}"))
    }

    /// That of what event `seq` of a session says.
    #[must_use]
    pub fn of_event(session: &SessionId, seq: u64) -> Self {
        Self(format!("{session}#{seq}"))
    }

    /// That of the `n`th thing that event `seq` says.
    #[must_use]
    pub fn of_part(session: &SessionId, seq: u64, n: usize) -> Self {
        Self(format!("{session}#{seq}.{n}"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Post {
    /// The version of AG-UI whose types it is written in.
    pub agui: String,
    pub id: PostId,
    pub room: RoomId,
    pub at_ms: u64,
    pub by: By,
    /// The post it is a reply to, the first one of its thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<PostId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<Quote>,
    /// Who is named in it, where a conversation has several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<SessionId>,
    /// The person's posts that it answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<PostId>,
    /// Its place in the log of the session that says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stands: Option<Stands>,
    #[serde(flatten)]
    pub what: What,
}

/// An event of a session's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stands {
    pub session: SessionId,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum By {
    You {
        /// The surface: `terminal`, `console`, `editor`.
        at: String,
    },
    Agent {
        session: SessionId,
        /// The child of it whose words they are.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child: Option<String>,
    },
    Harness,
}

/// How much of a conversation is told by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loud {
    #[default]
    All,
    /// Only questions, and what names you.
    Asks,
    Nothing,
}

/// How a person wants a conversation; the newest one counts whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Who is in it, where it is a group; the first one gets what names nobody.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<SessionId>,
    pub loud: Loud,
    pub pinned: bool,
    pub archived: bool,
}

/// How far a book was read: its writer, when it was begun, and the number of the last post.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Upto(pub String, pub u64, pub u64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum What {
    Message {
        message: Message,
    },
    /// Somebody wants to know something. Open until there is an answer, or it is withdrawn.
    Interrupt {
        interrupt: Interrupt,
    },
    /// The answer to one.
    Resume {
        interrupt_id: String,
        payload: serde_json::Value,
        /// In words: a choice by its label.
        say: String,
        /// The agent went on with its recommendation.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        assumed: bool,
    },
    /// Work could not go on.
    Error {
        message: String,
    },
    /// A session has begun; also one that goes on in the conversation of another.
    Began {
        session: SessionId,
        title: String,
        /// None where it has a folder of its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        /// What its machine did in the folder before it began.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        laid: Option<Box<Laid>>,
        machine: String,
        /// The main agent or the session that it comes from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// The session is called this now.
    Titled {
        title: String,
    },
    Room {
        room: Kept,
    },
    Edited {
        of: PostId,
        message: Message,
    },
    /// The newest with one key stands for all before it.
    Card {
        key: String,
        blocks: Vec<Block>,
    },
    /// To be looked through. What is said of it stands in its thread, with the passage as a quote.
    #[serde(alias = "plan")]
    Paper {
        #[serde(default)]
        kind: PaperKind,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
        path: String,
        version: u32,
        /// What is in it.
        pile: PileId,
        /// The version before this one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<PostId>,
    },
    /// Something to keep, for other agents or for the person.
    Note {
        title: String,
        /// The one that it takes the place of.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<PostId>,
        message: Message,
    },
    Became {
        of: PostId,
        version: u32,
        how: How,
    },
    Withdrawn {
        interrupt_id: String,
        why: String,
    },
    Sign {
        of: PostId,
        /// Empty: it is taken back.
        sign: String,
    },
    /// It is in the agent's context, at its place in the log.
    Taken {
        of: PostId,
    },
    Read {
        upto: Vec<Upto>,
    },
    /// To be unread again at that time.
    Later {
        of: PostId,
        until_ms: u64,
    },
    /// Gone from every copy.
    Removed {
        of: PostId,
    },
    /// The session went back: what it said from there on is not in its memory any more.
    Unlearned {
        from: u64,
    },
    /// A command of the person's was carried out.
    Did {
        say: String,
    },
    /// Of a newer version.
    #[serde(untagged)]
    Other(Object),
}

impl What {
    /// The post that it says something of.
    #[must_use]
    pub const fn about(&self) -> Option<&PostId> {
        match self {
            Self::Edited { of, .. }
            | Self::Became { of, .. }
            | Self::Sign { of, .. }
            | Self::Taken { of }
            | Self::Later { of, .. }
            | Self::Removed { of } => Some(of),
            _ => None,
        }
    }
}

impl Post {
    /// The draft that it is a comment on, if the person looks one through.
    #[must_use]
    pub fn comments_on(&self) -> Option<&PostId> {
        let is_yours = matches!(self.by, By::You { .. });
        self.quotes.iter().find_map(|quote| match &quote.of {
            Source::Draft { post } if is_yours => Some(post),
            _ => None,
        })
    }

    /// Which version of a paper it is.
    #[must_use]
    pub const fn version(&self) -> Option<u32> {
        match self.what {
            What::Paper { version, .. } => Some(version),
            _ => None,
        }
    }

    /// The content that it names and has not in itself: its pictures, files, changes and paper.
    #[must_use]
    pub fn piles(&self) -> Vec<PileId> {
        let own = match &self.what {
            What::Paper { pile, .. } => Some(pile.clone()),
            _ => None,
        };
        let blocks = self.blocks();
        let shown = blocks.iter().flat_map(Block::piles).cloned();
        let all = own.into_iter().chain(shown);
        all.filter(|pile| pile.sum().is_some()).collect()
    }

    /// What it shows beside words.
    #[must_use]
    pub fn blocks(&self) -> Vec<Block> {
        match &self.what {
            What::Message { message }
            | What::Edited { message, .. }
            | What::Note { message, .. } => super::handed::blocks_of(message),
            What::Card { blocks, .. } => blocks.clone(),
            What::Interrupt { interrupt } => {
                let ask = interrupt.metadata.as_ref().and_then(|more| more.get(OURS));
                let why = ask.and_then(|ask| ask.get("why")).cloned();
                let why = why.map(serde_json::from_value).and_then(Result::ok);
                why.unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    /// One that says `what`; the rest is added by who knows it.
    #[must_use]
    pub fn new(id: PostId, room: RoomId, at_ms: u64, by: By, what: What) -> Self {
        Self {
            agui: VERSION.to_owned(),
            id,
            room,
            at_ms,
            by,
            thread: None,
            quotes: Vec::new(),
            to: Vec::new(),
            answers: Vec::new(),
            stands: None,
            what,
        }
    }

    /// Whether it stands in the conversation by itself. The others only change how one looks.
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        matches!(
            self.what,
            What::Message { .. }
                | What::Interrupt { .. }
                | What::Error { .. }
                | What::Card { .. }
                | What::Paper { .. }
                | What::Note { .. }
                | What::Did { .. }
                | What::Began { .. }
        )
    }

    /// Whether it is unread until the person has seen it. A card never is.
    #[must_use]
    pub const fn is_news(&self) -> bool {
        !matches!(self.by, By::You { .. })
            && matches!(
                self.what,
                What::Message { .. }
                    | What::Interrupt { .. }
                    | What::Error { .. }
                    | What::Paper { .. }
                    | What::Note { .. }
            )
    }

    /// Its words, for a list and for an agent.
    #[must_use]
    pub fn say(&self) -> String {
        match &self.what {
            What::Message { message } | What::Edited { message, .. } => message.words(),
            What::Note { title, message, .. } => format!("{title}\n{}", message.words()),
            What::Interrupt { interrupt } => interrupt.message.clone().unwrap_or_default(),
            What::Error { message } => message.clone(),
            What::Paper { title, .. } | What::Began { title, .. } | What::Titled { title } => {
                title.clone()
            }
            What::Card { blocks, .. } => crate::session::block::say_all(blocks),
            What::Resume { say, .. } | What::Did { say } => say.clone(),
            _ => String::new(),
        }
    }
}
