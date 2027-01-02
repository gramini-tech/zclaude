//! The questions of a conversation, and how each of them stands.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::waits::Open;
use super::{Rank, Room, first_line, name_of};
use crate::agui::OURS;
use crate::agui::event::Interrupt;
use crate::inbox::post::{Post, PostId, What};
use crate::session::ask::Ask;
use crate::session::ids::SessionId;

/// How a question stands that was asked in a post.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Settled {
    Open,
    Answered(Said),
    Assumed {
        say: String,
    },
    /// Somebody chose otherwise after it was closed.
    Changed {
        #[serde(flatten)]
        now: Said,
        was: String,
    },
    Withdrawn {
        why: String,
    },
}

/// What somebody answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Said {
    pub by: String,
    pub at_ms: u64,
    pub say: String,
    /// The answer itself, in the form that was asked for.
    pub value: Value,
}

/// An answer to a question.
#[derive(Debug, Clone)]
pub(super) struct Answer {
    pub(super) said: Said,
    pub(super) is_assumed: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Question {
    pub(super) asked: Option<(PostId, u64, Interrupt)>,
    /// By whether it is late, and its rank. Late is what the log of the session has not: it came
    /// after another one, or changed somebody's mind.
    pub(super) given: BTreeMap<(bool, Rank), Answer>,
    pub(super) withdrawn: Option<String>,
}

impl Question {
    pub(super) fn settled(&self) -> Settled {
        if let Some(why) = &self.withdrawn {
            return Settled::Withdrawn { why: why.clone() };
        }
        // The one that the session heard, else the first.
        let Some(((is_late, rank), first)) = self.given.first_key_value() else {
            return Settled::Open;
        };
        let after = |((_, at), one): &(&(bool, Rank), &Answer)| {
            !is_late && at > rank && one.said.say != first.said.say
        };
        let changed = self.given.iter().filter(after);
        match changed.max_by_key(|((_, at), _)| at) {
            Some((_, changed)) => Settled::Changed {
                now: changed.said.clone(),
                was: first.said.say.clone(),
            },
            None if first.is_assumed => Settled::Assumed {
                say: first.said.say.clone(),
            },
            None => Settled::Answered(first.said.clone()),
        }
    }
}

/// A field of the ask that the question was made from.
fn asked<'a>(interrupt: &'a Interrupt, field: &str) -> Option<&'a serde_json::Value> {
    interrupt.metadata.as_ref()?.get(OURS)?.get(field)
}

impl Room {
    /// The question `id` as its session asked it.
    #[must_use]
    pub fn ask(&self, id: &str) -> Option<Ask> {
        let (interrupt, _) = self.asked(id)?;
        let ask = interrupt.metadata.as_ref()?.get(OURS)?;
        serde_json::from_value(ask.clone()).ok()
    }

    /// The question `id`, and how it stands.
    #[must_use]
    pub fn asked(&self, id: &str) -> Option<(&Interrupt, Settled)> {
        let question = self.questions.get(id)?;
        let (_, _, interrupt) = question.asked.as_ref()?;
        Some((interrupt, question.settled()))
    }

    /// The questions that nobody has answered.
    pub(super) fn open_questions(&self) -> impl Iterator<Item = Open> {
        self.questions.iter().filter_map(|(id, question)| {
            let (post, at_ms, interrupt) = question.asked.as_ref()?;
            let is_open = question.settled() == Settled::Open && !self.is_gone(post);
            is_open.then(|| Open {
                is: interrupt.reason.clone(),
                id: id.clone(),
                post: post.clone(),
                at_ms: *at_ms,
                say: first_line(interrupt.message.as_deref().unwrap_or_default()),
                stops: asked(interrupt, "stops").and_then(|stops| stops.as_str()) == Some("all"),
                until_ms: asked(interrupt, "until_ms").and_then(serde_json::Value::as_u64),
            })
        })
    }

    /// The questions of `session` among them.
    #[must_use]
    pub fn unanswered(&self, session: &SessionId) -> Vec<String> {
        let is_of = |post: &PostId| {
            let stands = self.lines.get(post).and_then(|line| line.stands.as_ref());
            stands.is_some_and(|stands| stands.session == *session)
        };
        let open = self.open_questions().filter(|open| is_of(&open.post));
        open.map(|open| open.id).collect()
    }

    pub(super) fn question(&mut self, id: &str) -> &mut Question {
        self.questions.entry(id.to_owned()).or_default()
    }

    /// What it answers.
    pub(super) fn answers(&mut self, post: &Post, rank: &Rank) {
        for of in &post.answers {
            let marks = self.marks.entry(of.clone()).or_default();
            marks.answered.insert(rank.clone());
        }
        if let What::Resume {
            interrupt_id,
            payload,
            say,
            assumed,
        } = &post.what
        {
            let given = Answer {
                said: Said {
                    by: name_of(&post.by),
                    at_ms: rank.0,
                    say: say.clone(),
                    value: payload.clone(),
                },
                is_assumed: *assumed,
            };
            let at = (post.stands.is_none(), rank.clone());
            self.question(interrupt_id).given.insert(at, given);
        }
    }
}
