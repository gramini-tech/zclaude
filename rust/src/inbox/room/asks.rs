//! The questions of a conversation, and how each of them stands.

use std::collections::BTreeSet;

use serde::Serialize;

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
    Answered {
        by: String,
        at_ms: u64,
        say: String,
    },
    Assumed {
        say: String,
    },
    /// Somebody chose otherwise after it was closed.
    Changed {
        by: String,
        at_ms: u64,
        say: String,
        was: String,
    },
    Withdrawn {
        why: String,
    },
}

/// An answer to a question.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Answer {
    /// The log of the session has it: the others came too late, or changed their mind.
    pub(super) is_late: bool,
    pub(super) rank: Rank,
    pub(super) by: String,
    pub(super) say: String,
    pub(super) is_assumed: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Question {
    pub(super) asked: Option<(PostId, u64, Interrupt)>,
    pub(super) given: BTreeSet<Answer>,
    pub(super) withdrawn: Option<String>,
}

impl Question {
    pub(super) fn settled(&self) -> Settled {
        if let Some(why) = &self.withdrawn {
            return Settled::Withdrawn { why: why.clone() };
        }
        // The one that the session heard, else the first.
        let Some(first) = self.given.first() else {
            return Settled::Open;
        };
        let after = |given: &&Answer| given.rank > first.rank && given.say != first.say;
        let changed = self
            .given
            .iter()
            .filter(after)
            .max_by_key(|given| &given.rank);
        match changed.filter(|_| !first.is_late) {
            Some(changed) => Settled::Changed {
                by: changed.by.clone(),
                at_ms: changed.rank.0,
                say: changed.say.clone(),
                was: first.say.clone(),
            },
            None if first.is_assumed => Settled::Assumed {
                say: first.say.clone(),
            },
            None => Settled::Answered {
                by: first.by.clone(),
                at_ms: first.rank.0,
                say: first.say.clone(),
            },
        }
    }
}

/// A question that waits for the person.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Open {
    pub id: String,
    pub post: PostId,
    pub at_ms: u64,
    pub say: String,
    /// All of the session waits for it.
    pub stops: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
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
    pub(super) fn open(&self) -> Vec<Open> {
        let open = self.questions.iter().filter_map(|(id, question)| {
            let (post, at_ms, interrupt) = question.asked.as_ref()?;
            let is_open = question.settled() == Settled::Open && !self.is_gone(post);
            is_open.then(|| Open {
                id: id.clone(),
                post: post.clone(),
                at_ms: *at_ms,
                say: first_line(interrupt.message.as_deref().unwrap_or_default()),
                stops: asked(interrupt, "stops").and_then(|stops| stops.as_str()) == Some("all"),
                until_ms: asked(interrupt, "until_ms").and_then(serde_json::Value::as_u64),
            })
        });
        let mut open: Vec<Open> = open.collect();
        open.sort_by_key(|open| open.at_ms);
        open
    }

    /// The questions of `session` among them.
    #[must_use]
    pub fn unanswered(&self, session: &SessionId) -> Vec<String> {
        let is_of = |post: &PostId| {
            let stands = self.lines.get(post).and_then(|line| line.stands.as_ref());
            stands.is_some_and(|stands| stands.session == *session)
        };
        let open = self.open().into_iter().filter(|open| is_of(&open.post));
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
            say,
            assumed,
            ..
        } = &post.what
        {
            let given = Answer {
                is_late: post.stands.is_none(),
                rank: rank.clone(),
                by: name_of(&post.by),
                say: say.clone(),
                is_assumed: *assumed,
            };
            self.question(interrupt_id).given.insert(given);
        }
    }
}
