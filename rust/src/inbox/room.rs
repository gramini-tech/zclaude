//! What the posts of one conversation come to. Each post is taken once, in whatever order they
//! arrive from the machines: the same posts always give the same conversation.

pub mod asks;
pub mod channels;
mod drafts;
mod given;
pub mod heads;
pub mod looks;
mod marks;
pub mod named;
mod notes;
pub mod seen;
mod waits;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use asks::Question;
use drafts::Drafts;
use given::Given;
use marks::Marks;
use named::Began;

use super::post::{By, Kept, Post, PostId, Stands, Upto, What};
use crate::agui::OURS;
use crate::session::ids::SessionId;

/// What decides between two posts that say the same thing differently: the later one.
pub type Rank = (u64, PostId);

/// Whose book it is, and when that was begun.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Writer {
    pub machine: String,
    pub born: u64,
}

/// Where a post lies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub writer: Arc<Writer>,
    pub n: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    /// The person's own words, which want an answer.
    Yours,
    News,
    /// The same, of work that could not go on.
    Trouble,
    /// It changes in place: only the newest is seen.
    Card,
    /// It only stands there.
    Plain,
}

impl Sort {
    /// Whether it is unread until the person has seen it.
    const fn is_news(self) -> bool {
        matches!(self, Self::News | Self::Trouble)
    }
}

/// A post that stands in the conversation.
#[derive(Debug, Clone)]
struct Line {
    at_ms: u64,
    place: Place,
    sort: Sort,
    stands: Option<Stands>,
    /// The first one of its thread.
    thread: Option<PostId>,
}

#[derive(Debug, Clone, Default)]
pub struct Room {
    lines: HashMap<PostId, Line>,
    marks: HashMap<PostId, Marks>,
    questions: BTreeMap<String, Question>,
    began: BTreeMap<Rank, Began>,
    title: Option<(Rank, String)>,
    kept: Option<(Rank, Kept)>,
    cards: BTreeMap<(String, String), Rank>,
    /// The titles of what was left here as a note.
    notes: BTreeMap<Rank, String>,
    drafts: Drafts,
    read: BTreeMap<Writer, u64>,
    read_ms: u64,
    /// What the person wrote for a session, wherever that was.
    given: BTreeMap<Rank, Given>,
    unlearned: BTreeSet<(SessionId, u64, u64)>,
    last: Option<(Rank, By, String)>,
}

fn name_of(by: &By) -> String {
    match by {
        By::You { .. } => "you".to_owned(),
        By::Agent { session, .. } => session.0.clone(),
        By::Harness => OURS.to_owned(),
    }
}

/// The later of the two stands.
fn newer<T>(slot: &mut Option<(Rank, T)>, rank: Rank, value: T) {
    if slot.as_ref().is_none_or(|(held, _)| *held < rank) {
        *slot = Some((rank, value));
    }
}

pub(super) fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    line.unwrap_or_default().chars().take(160).collect()
}

impl Room {
    /// Whether the post is there.
    #[must_use]
    pub fn knows(&self, id: &PostId) -> bool {
        self.lines.contains_key(id)
    }

    pub fn take(&mut self, post: &Post, place: Place) {
        let rank = (post.at_ms, post.id.clone());
        if post.is_shown() {
            self.stands(post, &rank, &place);
        }
        self.answers(post, &rank);
        self.drafts(post, &rank);
        if matches!(post.by, By::You { .. }) && post.stands.is_none() {
            self.gives(post, &rank);
        }
        match &post.what {
            What::Interrupt { interrupt } => {
                let asked = (post.id.clone(), post.at_ms, interrupt.clone());
                self.question(&interrupt.id).asked = Some(asked);
            }
            What::Withdrawn { interrupt_id, why } => {
                self.question(interrupt_id).withdrawn = Some(why.clone());
            }
            What::Began { .. } | What::Titled { .. } | What::Room { .. } => {
                self.is_called(post, rank);
            }
            What::Read { upto } => self.is_read(upto, post.at_ms),
            What::Unlearned { from } => {
                let at = post.stands.iter();
                let range = at.map(|at| (at.session.clone(), *from, at.seq));
                self.unlearned.extend(range);
            }
            _ => self.marks(post, rank, place),
        }
    }

    /// It is one of the posts that are seen.
    fn stands(&mut self, post: &Post, rank: &Rank, place: &Place) {
        let sort = match (&post.by, &post.what) {
            (By::You { .. }, What::Message { .. }) => Sort::Yours,
            (_, What::Card { .. }) => Sort::Card,
            (_, What::Error { .. }) => Sort::Trouble,
            _ if post.is_news() => Sort::News,
            _ => Sort::Plain,
        };
        let line = Line {
            at_ms: post.at_ms,
            place: place.clone(),
            sort,
            stands: post.stands.clone(),
            thread: post.thread.clone(),
        };
        // Two machines may both have written it down: the first of them counts on each.
        let is_first = |held: &Line| (line.at_ms, &line.place) < (held.at_ms, &held.place);
        if self.lines.get(&post.id).is_none_or(is_first) {
            self.lines.insert(post.id.clone(), line);
        }
        if sort == Sort::Yours || sort.is_news() {
            let is_last = self.last.as_ref().is_none_or(|(held, ..)| held < rank);
            if is_last {
                self.last = Some((rank.clone(), post.by.clone(), first_line(&post.say())));
            }
        }
    }

    fn is_read(&mut self, upto: &[Upto], at_ms: u64) {
        for Upto(machine, born, n) in upto {
            let writer = Writer {
                machine: machine.clone(),
                born: *born,
            };
            let held = self.read.entry(writer).or_default();
            *held = (*held).max(*n);
        }
        self.read_ms = self.read_ms.max(at_ms);
    }
}
