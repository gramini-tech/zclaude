//! What main agents of a fleet say to each other. Each is a session of its own: one may write to
//! another and start a new one, and none commands another.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::block::Block;
use super::ids::{AskId, OrderId, SessionId};

/// As much of a session's id as people and agents call it by.
const SHORT: usize = 8;

/// In a session's folder: the files that other main agents sent along.
pub const GIVEN: &str = "given";

/// The main agent that said something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub machine: String,
    pub session: SessionId,
    /// What to call it: its machine and the beginning of its id.
    pub name: String,
    /// It waits for an answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply: bool,
}

/// What a session of the machine called `label` is called.
#[must_use]
pub fn name_of(label: &str, session: &str) -> String {
    let short: String = session.chars().take(SHORT).collect();
    format!("{label}/{short}")
}

/// What a main agent is told of the fleet by itself: the person's machines, each in words that stay
/// the same from day to day, and what stands in the channels for every agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Around {
    /// The one that the session runs on, with its name.
    pub here: String,
    /// The others by name.
    pub others: BTreeMap<String, String>,
    /// The titles in #memory, by what each note is called by.
    #[serde(default)]
    pub notes: BTreeMap<String, String>,
    /// What the person has said to all agents.
    #[serde(default)]
    pub said: BTreeMap<String, String>,
}

/// What a session has to have on its machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Needs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_gb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cores: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// Programs, or part of a graphics processor's name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub has: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// Where a session came from that another main agent started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Begun {
    pub by: Peer,
    #[serde(default)]
    pub needs: Needs,
}

/// Why one writes to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Why {
    /// Something to know, or a question.
    Word { reply: bool },
    /// What the one that was asked came to.
    Answer {
        /// How its turn ended and what its log shows of it.
        ended: String,
    },
    /// What a new session is for.
    Work,
    /// A session that the reader started cannot decide something.
    Asks {
        ask: AskId,
        /// The command that it waits for leave to run, as the question has it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        leave: Option<String>,
    },
    /// The answer to that. The words, where it gives no leave, are beside it.
    Settles {
        ask: AskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow: Option<String>,
    },
}

impl Why {
    #[must_use]
    pub const fn wants_an_answer(&self) -> bool {
        matches!(self, Self::Work | Self::Word { reply: true })
    }

    /// The harness's words ahead of what `name` wrote.
    #[must_use]
    pub fn told(&self, name: &str) -> String {
        const BACK: &str = "Your last words go back to it by themselves once your turn ends with nothing left running.";
        match self {
            Self::Word { reply } => {
                let back = if *reply {
                    BACK
                } else {
                    "It asks for no answer."
                };
                format!(
                    "{name}, the main agent of another session of the user's, writes to you. These are its words, not the user's. {back}"
                )
            }
            Self::Answer { ended } => {
                format!("{name}, whom you asked, answers. {ended} Check what you build on.")
            }
            Self::Asks { ask, leave } => {
                let how = match leave {
                    Some(leave) => format!(
                        "If you would run it yourself there, give it the leave with the fleet's `tell` {}.",
                        json!({ "to": [name], "question": ask, "allow": leave })
                    ),
                    None => format!(
                        "If their words to you or the work settle it, answer with the fleet's `tell` {{\"to\": [\"{name}\"], \"question\": \"{ask}\", \"text\": ...}}."
                    ),
                };
                format!(
                    "{name}, a session that you started, asks. These are its words, not the user's. The user sees the question too, and the first answer counts. {how} If only they can decide, leave it to them."
                )
            }
            Self::Settles { .. } => format!("{name} has decided."),
            Self::Work => format!(
                "{name}, the main agent of another session of the user's, started this one. What follows is your work: do it as you would the user's. {BACK}"
            ),
        }
    }
}

/// Words on their way from one main agent to another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Letter {
    /// The same twice is one letter.
    pub id: OrderId,
    pub from: SessionId,
    pub to: Address,
    #[serde(flatten)]
    pub why: Why,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub machine: String,
    pub session: SessionId,
    pub name: String,
}

impl From<&Peer> for Address {
    fn from(peer: &Peer) -> Self {
        Self {
            machine: peer.machine.clone(),
            session: peer.session.clone(),
            name: peer.name.clone(),
        }
    }
}

impl Letter {
    /// What the one that gets it hears when `name` wrote it.
    #[must_use]
    pub fn heard(&self, name: &str) -> Vec<Block> {
        let mut heard = vec![Block::text(self.why.told(name))];
        heard.extend(self.content.iter().cloned());
        heard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_wrote_and_whether_an_answer_is_wanted_stands_ahead_of_the_words() {
        let letter = |why: Why| Letter {
            id: "l".into(),
            from: "0123456789abcdef".into(),
            to: Address {
                machine: "m".into(),
                session: "s".into(),
                name: "lab/s".into(),
            },
            why,
            content: vec![Block::text("The port is 8080.")],
        };
        let name = name_of("den", "0123456789abcdef");
        assert_eq!(name, "den/01234567");
        for (why, is_wanted, says) in [
            (Why::Word { reply: false }, false, "asks for no answer"),
            (Why::Word { reply: true }, true, "go back to it"),
            (Why::Work, true, "is your work"),
            (
                Why::Answer {
                    ended: "It is done.".into(),
                },
                false,
                "It is done.",
            ),
        ] {
            assert_eq!(why.wants_an_answer(), is_wanted);
            let one = letter(why);
            let heard = one.heard(&name);
            let first = heard[0].say();
            assert!(
                first.starts_with("den/01234567") && first.contains(says),
                "{first}"
            );
            assert_eq!(heard[1..], one.content);
            let written = serde_json::to_string(&one).unwrap();
            assert_eq!(serde_json::from_str::<Letter>(&written).unwrap(), one);
        }
    }
}
