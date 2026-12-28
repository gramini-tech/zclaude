//! What is in hand, with the words and the limits that hold for it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::super::{Here, tell};
use crate::native::opinion::Work;
use crate::native::team::settled;
use crate::session::block::say_all;
use crate::session::event::Body;
use crate::session::ids::ItemId;
use crate::session::list::{How, Item, limits, words};

const HAND: &str = "hand";
const RUNS: &str =
    " Run its check in the reply that finishes it: that ends it and begins the next.";

/// The item that is worked on now, when it is another than before.
pub(super) fn told(item: &Item, told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    let now = json!(format!("{}.{}", item.id, item.tries));
    let new = Some(now).filter(|now| told.get(HAND) != Some(now));
    // A strong model has just said itself what it does.
    if here.guide.is_light() && item.by.is_none() && item.add.tried.is_empty() {
        let silent = |now| vec![tell(HAND, now, String::new(), None)];
        return new.map_or_else(Vec::new, silent);
    }
    new.map_or_else(Vec::new, |now| bodies(item, now, told, here))
}

fn bodies(item: &Item, now: Value, told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    let kind = item.add.kind.map(|kind| (format!("kind.{kind}"), kind));
    let kind = kind.filter(|(key, _)| !told.contains_key(key));
    // A child has read in its first words how to go about what it was started for.
    let how = kind
        .as_ref()
        .filter(|_| !is_given(item, here) || item.id != ItemId::from("i1"));
    let how = how.map(|(_, kind)| format!("{kind}: {}", kind.told()));
    let shown = kind.as_ref().map(|(_, kind)| {
        let shown_by = kind.row().shown_by;
        let ends = item.add.check().and_then(How::command).map_or("", |_| RUNS);
        format!("What shows {kind}: {shown_by}.{ends}")
    });
    let more: Vec<String> = how
        .into_iter()
        .chain(shown)
        .chain(framed(item, here))
        .chain(asked(item, here))
        .chain(tried(item))
        .collect();
    let kind = kind.map(|(key, _)| tell(&key, json!(true), String::new(), None));
    let hand = tell(HAND, now, text(item, here, &more), None);
    kind.into_iter().chain([hand]).collect()
}

/// Whether a child was given it: its first words have what was asked.
fn is_given(item: &Item, here: &Here<'_>) -> bool {
    here.cx.journal.opened().parent.is_some() && item.by.is_some()
}

/// A child has read it in its first words for what it was started for.
fn framed(item: &Item, here: &Here<'_>) -> Option<String> {
    let later = Some(item).filter(|item| is_given(item, here) && item.id != ItemId::from("i1"));
    let settled = later.and_then(|item| settled(&item.add));
    settled.map(|text| text.trim().to_owned())
}

fn asked(item: &Item, here: &Here<'_>) -> Vec<String> {
    if is_given(item, here) {
        return Vec::new();
    }
    let words = item.add.words.iter();
    let words = words.map(|words| format!("It answers: \"{words}\""));
    words.chain(limits_on(item, here)).collect()
}

fn tried(item: &Item) -> Option<String> {
    let tried = &item.add.tried;
    (!tried.is_empty()).then(|| format!("Tried before: {}.", tried.join("; ")))
}

/// Nothing where a child has only what it was started for in hand.
fn text(item: &Item, here: &Here<'_>, more: &[String]) -> String {
    let known = is_given(item, here).then_some(item);
    let known = known.filter(|item| more.is_empty() && item.id == ItemId::from("i1"));
    let said = || {
        let first = format!("In hand: {} {}.", item.id, item.text());
        [&[first], more].concat().join("\n")
    };
    known.map_or_else(said, |_| String::new())
}

/// The limits in the request that the item answers.
fn limits_on(item: &Item, here: &Here<'_>) -> Option<String> {
    let quote = words(item.add.words.as_deref().unwrap_or_default());
    let parent = here.cx.journal.opened().parent.clone();
    let look = |work: &Work<'_>| {
        let said = work
            .events
            .iter()
            .rev()
            .filter_map(|event| match &event.body {
                Body::Said { by, content, .. } if by.leads(parent.as_ref()) => {
                    Some(say_all(content))
                }
                _ => None,
            });
        let mut said = said.filter(|text| {
            quote.is_empty() || words(text).windows(quote.len()).any(|run| run == quote)
        });
        said.next()
    };
    let request = here.cx.past.judge(here.cx, look)??;
    let limits = limits(&request);
    (!limits.is_empty()).then(|| format!("Limits that the user set: {}", limits.join(" ")))
}
