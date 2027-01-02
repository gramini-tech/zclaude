//! Someone wants something: a person at a keyboard, a page, a phone, another session or a
//! schedule. An order carries an id its sender chose, so sending it twice has one effect, and it
//! ends in an event or a refusal that says why.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::block::{Block, Unknown};
use super::event::Author;
use super::ids::{AskId, ItemId, OrderId};
use super::list::ListChange;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub id: OrderId,
    pub by: Author,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum What {
    /// The order's id is the item's. When a running turn reads it is what the harness's `Can` says.
    Say {
        content: Vec<Block>,
    },
    Answer {
        ask: AskId,
        value: Value,
    },
    /// Of the list: from whoever leads, an instruction; from a child, what it did with its own.
    List {
        /// As the sender calls it; nobody has named one that is new.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<ItemId>,
        change: Box<ListChange>,
        /// Who decided it, where that was not the sender.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<Author>,
        /// The event of the sender's log that this is, where it tells and does not ask.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heard: Option<u64>,
    },
    /// Something to know, which goes along with the next request and wakes nobody.
    Note {
        text: String,
    },
    /// End the running turn. The session stays.
    Stop,
    /// Go back to just before event `to`: the conversation, and the files changed since. 0: before
    /// what was said last.
    Rewind {
        to: u64,
    },
    /// The harness's own options (model, effort, mode), as it names them.
    Set {
        values: BTreeMap<String, Value>,
    },
    /// Fold the conversation up.
    Compact {
        /// What the summary is to hold, in the person's words. From the session's lead: the summary
        /// itself, so that no model is asked for one.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        keep: String,
    },
    /// A shell command, or a `/command` that the harness answers, beside the model. A person's own is
    /// judged by nobody, that of the session's lead by the session's gate.
    Run {
        command: String,
    },
    /// What the person ran in a terminal for this session has ended. From the daemon alone.
    Ran {
        command: String,
        exit: i32,
        /// The last of what it printed.
        printed: String,
    },
    /// End the session.
    End,
    #[serde(untagged)]
    Other(Unknown),
}

/// Who carries an order out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// A task: a model reads it.
    Model,
    /// A command, which is done at the next safe point and costs no request.
    Code,
}

impl What {
    /// Whether it says what only the daemon knows: that a command runs in a terminal of the person's, or
    /// how it ended there.
    #[must_use]
    pub fn is_the_daemons(&self) -> bool {
        match self {
            Self::Ran { .. } => true,
            Self::Answer { value, .. } => value.get("run").is_some(),
            _ => false,
        }
    }

    #[must_use]
    pub const fn is_for(&self) -> For {
        match self {
            Self::Say { .. } | Self::Answer { .. } => For::Model,
            Self::List { .. }
            | Self::Note { .. }
            | Self::Stop
            | Self::Rewind { .. }
            | Self::Set { .. }
            | Self::Compact { .. }
            | Self::Run { .. }
            | Self::Ran { .. }
            | Self::End
            | Self::Other(_) => For::Code,
        }
    }

    /// Fold the conversation up, with nothing said of what to keep.
    #[must_use]
    pub const fn compact() -> Self {
        Self::Compact {
            keep: String::new(),
        }
    }
}

/// Why an order had no effect.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "refused", content = "why", rename_all = "snake_case")]
pub enum Refused {
    #[error("{0} was already answered")]
    Answered(AskId),
    #[error("there is no open ask {0}")]
    NoAsk(AskId),
    #[error("{0}")]
    Invalid(String),
    /// This harness has no such thing, as its `Can` says.
    #[error("{0}")]
    Cannot(String),
    #[error("the session has ended")]
    Over,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn orders_come_back_as_they_went() {
        for what in [
            What::Say {
                content: vec![Block::text("hi")],
            },
            What::Answer {
                ask: "a".into(),
                value: json!({"allow":0}),
            },
            What::List {
                item: Some("i2".into()),
                change: Box::new(ListChange::Start),
                of: Some(Author::Harness),
                heard: Some(4),
            },
            What::Note {
                text: "seen".into(),
            },
            What::Stop,
            What::Rewind { to: 7 },
            What::Set {
                values: [("model".to_owned(), json!("x"))].into(),
            },
            What::compact(),
            What::Run {
                command: "make".into(),
            },
            What::Ran {
                command: "sudo make".into(),
                exit: 0,
                printed: "done".into(),
            },
            What::End,
        ] {
            let order = Order {
                id: "o1".into(),
                by: Author::Owner {
                    at: "terminal".into(),
                },
                what,
            };
            let text = serde_json::to_string(&order).unwrap();
            assert_eq!(
                serde_json::from_str::<Order>(&text).unwrap(),
                order,
                "{text}"
            );
        }
        let old: What = serde_json::from_value(json!({"do":"compact"})).unwrap();
        assert_eq!(old, What::compact());
        let newer: What = serde_json::from_value(json!({"do":"dance"})).unwrap();
        assert!(matches!(newer, What::Other(_)));
    }
}
