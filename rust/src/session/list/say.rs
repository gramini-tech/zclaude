//! The list in words: one line an item, the same for the model, a handoff and every surface.

use std::fmt::Write as _;

use serde::Serialize;

use super::{Changed, Item, List, ListChange, Moment, Notice, Owner, Stage, State, Why};
use crate::model::effort::Effort;
use crate::model::kinds::Kind;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::ItemId;

/// An item as a surface shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub id: ItemId,
    /// The letter of the child whose it is.
    pub owner: Option<String>,
    pub text: String,
    pub kind: Option<Kind>,
    pub rank: u8,
    pub state: &'static str,
    /// What is in the way, how it was verified, or why it ended.
    pub why: Option<String>,
    /// What whoever works on it has said last of how far it is, and when.
    pub status: Option<String>,
    pub status_ms: Option<u64>,
    pub since_ms: u64,
    pub spent_ms: u64,
    pub within_ms: u64,
    pub check: Option<String>,
    pub words: Option<String>,
    pub needs: Vec<ItemId>,
    pub tries: u32,
    pub effort: Option<Effort>,
    pub attempt: u32,
}

/// Minutes, begun ones counted.
const fn minutes(ms: u64) -> u64 {
    ms.div_ceil(60_000)
}

impl Moment<'_> {
    #[must_use]
    pub fn row(&self, item: &Item) -> Row {
        let state = self.state(item);
        Row {
            id: item.id.clone(),
            owner: match &item.owner {
                Owner::Child(id) => self.list.children.get(id).map(|child| child.name.clone()),
                Owner::Here | Owner::Team => None,
            },
            text: item.add.text.clone(),
            kind: item.add.kind,
            rank: self.rank(item).number(),
            why: why(item, &state),
            status: item.status.as_ref().map(|status| status.text.clone()),
            status_ms: item.status.as_ref().map(|status| status.at_ms),
            state: state.word(),
            since_ms: self.since_ms(item),
            spent_ms: self.spent_ms(item),
            within_ms: item.within_ms(),
            check: item.add.check().map(|how| how.say().to_owned()),
            words: item.add.words.clone(),
            needs: item.add.needs.clone(),
            tries: item.tries,
            effort: item.add.effort,
            attempt: item.attempt,
        }
    }

    /// Every item, in order.
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let all = self.in_order().into_iter();
        all.map(|(item, _)| self.row(item)).collect()
    }

    /// `i2 (3) fix the table: in progress, 6 of 15 min; 2 min ago: two of four tests pass`
    #[must_use]
    pub fn line(&self, item: &Item) -> String {
        let row = self.row(item);
        let mut line = format!("{} ({}) {}: {}", row.id, row.rank, row.text, row.state);
        if item.stage == Stage::Going {
            let of = minutes(row.within_ms);
            let _ = write!(line, ", {} of {of} min", minutes(self.tried_ms(item)));
        }
        line += &room(item);
        if let Some(why) = row.why {
            let _ = write!(line, " ({why})");
        }
        if let Some(latest) = self.latest(item, &self.state(item)) {
            let _ = write!(line, "; {latest}");
        }
        line
    }

    /// The lines of all that is not over, in order.
    #[must_use]
    pub fn open_lines(&self) -> Vec<String> {
        let all = self.in_order().into_iter();
        let open = all.filter(|(item, state)| item.is_open() || *state == State::Orphaned);
        open.map(|(item, _)| self.line(item)).collect()
    }
}

/// Which attempt at an item that is not over this is, and how hard it is thought about, where that is
/// not the usual.
fn room(item: &Item) -> String {
    let attempt = (item.attempt > 1).then(|| format!(", attempt {}", item.attempt));
    let effort = item.add.effort.map(|effort| format!(", {effort} effort"));
    let all = attempt.into_iter().chain(effort);
    all.filter(|_| item.is_open()).collect()
}

fn why(item: &Item, state: &State) -> Option<String> {
    match state {
        State::Idle(why) if why.is_empty() => Some("no sign of life".to_owned()),
        State::Blocked(why) | State::Idle(why) => {
            let why: Vec<String> = why.iter().map(Why::to_string).collect();
            Some(why.join(", "))
        }
        State::Is(Stage::Errored) => item.failure.as_ref().map(super::Failure::say),
        State::Is(Stage::Verified) => item.seen.as_ref().map(|(_, shown)| shown.clone()),
        State::Is(Stage::Cancelled) => item.end.clone(),
        State::Is(Stage::Given) => item.end.as_ref().map(|to| format!("to {to}")),
        // Sent back: what was wrong with it.
        State::Is(Stage::New | Stage::Going) => item.seen.as_ref().map(|(_, shown)| shown.clone()),
        _ => None,
    }
    .filter(|why| !why.is_empty())
}

/// A change as a log line tells it, with its item as it is after it. `None` where nobody needs to
/// read it.
#[must_use]
pub fn said_of(item: &Item, change: &ListChange) -> Option<String> {
    let of = |word: &str| format!("{word} {}: {}", item.id, item.text());
    Some(match change {
        ListChange::Add(added) => {
            let from = added.from.iter().map(|from| format!(", from {from}"));
            of("listed") + &from.collect::<String>()
        }
        ListChange::Start => of("begun"),
        ListChange::Set(set) => format!("{} {}", item.id, said_of_set(set)),
        ListChange::Done { frame, .. } => {
            let frame = frame.iter().map(|frame| format!("\n{frame}"));
            of("complete") + &frame.collect::<String>()
        }
        ListChange::Close { .. } => of("verified"),
        ListChange::Verify { ok, shown, .. } => {
            let word = if *ok { "verified" } else { "not done" };
            format!("{} ({shown})", of(word))
        }
        ListChange::Fail { why } => format!("{} ({})", of("errored"), why.say()),
        ListChange::Cancel { why } => format!("{} ({why})", of("cancelled")),
        ListChange::Give { to } => format!("{} (to {to})", of("reassigned")),
        ListChange::Noticed(notice) => of(said_of_notice(*notice)?),
        ListChange::Other(_) => return None,
    })
}

const fn said_of_notice(notice: Notice) -> Option<&'static str> {
    match notice {
        Notice::Late { .. } => Some("over its time"),
        Notice::Idle { since_ms: 0 } => None,
        Notice::Idle { .. } => Some("no sign of life"),
    }
}

/// What is otherwise with an item: `now 3, needs i1`.
fn said_of_set(set: &Changed) -> String {
    let mut out = Vec::new();
    out.extend(set.text.as_ref().map(|text| format!("is now: {text}")));
    out.extend(set.before.as_ref().map(super::Place::say));
    out.extend(set.rank.map(|rank| format!("now has priority {rank}")));
    out.extend(set.kind.map(|kind| format!("is {kind}")));
    out.extend(
        set.attempt
            .map(|attempt| format!("is begun anew, attempt {attempt}")),
    );
    out.extend(set.within_min.map(|within| format!("has {within} min")));
    out.extend(set.effort.map(|effort| format!("has {effort} effort")));
    out.extend(set.more.as_ref().map(|found| format!("because {found}")));
    out.extend(
        set.check
            .as_ref()
            .map(|how| format!("is shown by `{}`", how.say())),
    );
    if let Some(needs) = &set.needs {
        let needs: Vec<&str> = needs.iter().map(ItemId::as_str).collect();
        out.push(if needs.is_empty() {
            "needs nothing".to_owned()
        } else {
            format!("needs {}", needs.join(", "))
        });
    }
    out.extend(set.hold.as_ref().map(|hold| {
        if hold.why.is_empty() {
            "is free again".to_owned()
        } else {
            format!("waits: {}", hold.why)
        }
    }));
    out.extend(
        set.status
            .as_ref()
            .map(|status| format!("status: {status}")),
    );
    out.join(", ")
}

/// One step in the life of an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub seq: u64,
    pub at_ms: u64,
    /// `you`, `the lead`, a child by its letter, or `cdeck`.
    pub by: String,
    pub said: String,
}

/// Everything that was said of `item`, oldest first, with who said it and when.
#[must_use]
pub fn history(events: &[&Event], item: &ItemId) -> Vec<Step> {
    let mut list = List::default();
    let step = |event: &&Event| {
        list.take(event, true);
        let Body::Listed(listed) = &event.body else {
            return None;
        };
        let of = list.get(item).filter(|_| listed.item == *item)?;
        Some(Step {
            seq: event.seq,
            at_ms: event.at_ms,
            by: list.name_by(of, listed.by.as_ref()),
            said: said_of(of, &listed.change)?,
        })
    };
    events.iter().filter_map(step).collect()
}

impl List {
    /// Who said something of `item`, as this session calls them.
    fn name_by(&self, item: &Item, by: Option<&Author>) -> String {
        match by {
            Some(Author::Owner { .. }) => "you".to_owned(),
            Some(Author::Harness) => "cdeck".to_owned(),
            Some(Author::Peer(peer)) => peer.name.clone(),
            Some(Author::Session { session }) => self
                .children
                .get(session)
                .map_or_else(|| "the lead".to_owned(), |child| child.name.clone()),
            None => match &item.owner {
                Owner::Child(_) => self.name_of(&item.owner).to_owned(),
                Owner::Here | Owner::Team if self.is_a_childs() => "the child".to_owned(),
                Owner::Here | Owner::Team => "the lead".to_owned(),
            },
        }
    }
}
