//! One post of the chat between a person and the main agents. It never changes: what is edited,
//! read or answered is said by a post of its own, so two copies are put together by having both.

use serde::{Deserialize, Serialize};

use crate::agui::event::{Interrupt, Message, Object, VERSION};
use crate::session::block::Block;
use crate::session::ids::SessionId;

macro_rules! name {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                Self(text.to_owned())
            }
        }
    };
}

name!(
    /// Of a post: that of the order or event it stands for, so that posting it twice is one post.
    PostId
);
name!(
    /// A conversation: that of the session it began with, or a group's own.
    RoomId
);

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
    /// That of what event `seq` of a session says.
    #[must_use]
    pub fn of_event(session: &SessionId, seq: u64) -> Self {
        Self(format!("{session}#{seq}"))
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

/// A passage that is spoken of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub of: Source,
    /// The first and the last line, where it has lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Source {
    /// Of a message or a plan, in this conversation or another.
    Post {
        post: PostId,
    },
    File {
        path: String,
    },
    Diff {
        path: String,
    },
    Output {
        name: String,
    },
    #[serde(untagged)]
    Other(Object),
}

/// What became of a passage that was commented on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Done,
    /// It was left as it is, and why.
    Not(String),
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
        project: String,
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
    /// A plan to be looked at. What is said of it stands in its thread, with the passage as a quote.
    Plan {
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
        path: String,
        version: u32,
        /// The hash of what is in it: the file is asked for by that.
        sha256: String,
        /// The version before this one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<PostId>,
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
    /// What it shows beside words.
    #[must_use]
    pub fn blocks(&self) -> Vec<Block> {
        match &self.what {
            What::Message { message } | What::Edited { message, .. } => {
                super::handed::blocks_of(message)
            }
            What::Card { blocks, .. } => blocks.clone(),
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
                | What::Plan { .. }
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
                    | What::Plan { .. }
            )
    }

    /// Its words, for a list and for an agent.
    #[must_use]
    pub fn say(&self) -> String {
        match &self.what {
            What::Message { message } | What::Edited { message, .. } => message.words(),
            What::Interrupt { interrupt } => interrupt.message.clone().unwrap_or_default(),
            What::Error { message } => message.clone(),
            What::Plan { title, .. } | What::Began { title, .. } | What::Titled { title } => {
                title.clone()
            }
            What::Card { blocks, .. } => crate::session::block::say_all(blocks),
            What::Resume { say, .. } | What::Did { say } => say.clone(),
            _ => String::new(),
        }
    }
}
