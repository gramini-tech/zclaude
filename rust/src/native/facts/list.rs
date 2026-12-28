//! What is told of the list before a request: what others did with it, and what is in hand with
//! the words and the limits that hold for it. What the model did itself it knows.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Here, tell};
use crate::native::wake::now_ms;
use crate::session::event::Body;
use crate::session::list::{Item, List, Moment, Notice, Owner, Stage};

mod first;
mod hand;

/// Up to which event the changes of others were told.
const NEWS: &str = "list";
/// What a call of `list` itself has shown: each item with its last event.
pub const SHOWN: &str = "list.shown";
const LATE: &str = "late";
/// For which status of what is in hand a new one was asked.
const STATUS: &str = "status";
/// So many changes are told one by one.
const LINES: usize = 12;

#[must_use]
pub fn told(told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    if here.cx.past.is_off() {
        return Vec::new();
    }
    let (news, hand, unsaid_min) = here.cx.journal.list(|list| {
        let moment = list.at(now_ms());
        let hand = moment
            .queue()
            .into_iter()
            .find(|item| item.stage == Stage::Going);
        let unsaid_min = hand.and_then(|item| moment.unsaid_min(item));
        (news(list, &moment, hand, told), hand.cloned(), unsaid_min)
    });
    let first = first::told(told, here);
    let mut all: Vec<Body> = first.into_iter().chain(news).collect();
    if let Some(item) = hand {
        all.extend(hand::told(&item, told, here));
        all.extend(late(&item, told));
        // Nobody reads the status of a strong model that works alone, but whoever leads it does.
        if !here.guide.is_light() || here.cx.journal.opened().parent.is_some() {
            all.extend(unsaid(&item, unsaid_min, told));
        }
    }
    all
}

/// Much was worked on what is in hand since its status was said. It is asked for with a request that is
/// made anyway.
fn unsaid(item: &Item, min: Option<u64>, told: &BTreeMap<String, Value>) -> Option<Body> {
    let since = item.status.as_ref().map_or(item.begun, |status| status.seq);
    let now = json!(format!("{}.{since}.{}", item.id, min?));
    let text = format!(
        "{} has had no `status` for {} min of work. `set` it beside your next calls: what is done and what is next.",
        item.id, min?
    );
    (told.get(STATUS) != Some(&now)).then(|| tell(STATUS, now, text, None))
}

/// What was said of items by somebody else, and that they are over by what a check showed.
fn news(
    list: &List,
    moment: &Moment<'_>,
    hand: Option<&Item>,
    told: &BTreeMap<String, Value>,
) -> Option<Body> {
    let upto = told.get(NEWS).and_then(Value::as_u64).unwrap_or_default();
    let is_theirs = |item: &&Item| item.owner != Owner::Team || !item.is_open();
    let new = list.items().iter().filter(|item| item.news > upto);
    let mut new: Vec<&Item> = new.filter(is_theirs).collect();
    let newest = new.iter().map(|item| item.news).max()?;
    new.retain(|item| !is_known(item, hand, told));
    new.sort_by_key(|item| item.news);
    let text = said_of(&new, moment);
    Some(tell(NEWS, json!(newest), text.unwrap_or_default(), None))
}

/// Whether the model has seen this already, in the answer of a call or as what is in hand.
fn is_known(item: &Item, hand: Option<&Item>, told: &BTreeMap<String, Value>) -> bool {
    let shown = told
        .get(SHOWN)
        .and_then(|shown| shown.get(item.id.as_str()));
    let is_shown = shown.and_then(Value::as_u64) == Some(item.news);
    is_shown || hand.is_some_and(|hand| hand.id == item.id)
}

/// The last of them, a line each.
fn said_of(new: &[&Item], moment: &Moment<'_>) -> Option<String> {
    let more = new.len().saturating_sub(LINES);
    let lines = new.iter().skip(more).map(|item| moment.line(item));
    let rest = (more > 0).then(|| format!("and {more} more; `list` {{}} shows all"));
    let lines: Vec<String> = lines.chain(rest).collect();
    (!lines.is_empty()).then(|| format!("New on the list:\n{}", lines.join("\n")))
}

/// What is in hand has taken longer than it was given; told again when the time has doubled.
fn late(item: &Item, told: &BTreeMap<String, Value>) -> Option<Body> {
    let Some(Notice::Late { spent_ms }) = item.notice else {
        return None;
    };
    let now = json!(format!("{} {spent_ms}", item.id));
    if told.get(LATE) == Some(&now) {
        return None;
    }
    let text = format!(
        "{} has taken {} min and was given {}. Finish it, cut it in two, or `set` its `within` anew.",
        item.id,
        spent_ms / 60_000,
        item.within_ms() / 60_000
    );
    Some(tell(LATE, now, text, None))
}
