//! What a program changes by sending the state back with something in it otherwise: what the session
//! is set to, and its list. The rest of the state says what is, and is nobody's to change.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::session::ids::ItemId;
use crate::session::list::{Added, Changed, Item, List, ListChange, Place};
use crate::session::options::{FOLDERS, WITHIN};
use crate::session::order::What;

/// The event since which the list and the settings are as they are. A state without the newest of them
/// is an old one, and what differs in it is nobody's wish.
pub const SINCE: &str = "edited";

const OLD: &str = "The list or the settings have changed since the state that was sent along. Send the change again with the state as it is now.";

/// Fields of an item that are another's to say: whoever works on it, or its list.
const NOT_HERE: [&str; 6] = ["kind", "check", "within_ms", "effort", "needs", "words"];

#[derive(Debug, Default)]
pub struct Edits {
    /// Each under a name of its own within the request.
    pub orders: Vec<(String, What)>,
    /// Why something else that differs was left out.
    pub left_out: Vec<String>,
}

/// An item as the program sends it. One without an id, or with one that nobody knows, is new.
#[derive(Debug, Deserialize)]
struct Row {
    #[serde(default)]
    id: Option<ItemId>,
    text: String,
}

/// What differs in `theirs` from `now`, whose list is `list`.
#[must_use]
pub fn edits(theirs: &Value, now: &Value, list: &List) -> Edits {
    let mut edits = Edits::default();
    edits.settings(&theirs["set"], &now["set"]);
    edits.list(&theirs["list"], &now["list"], list);
    edits.of_state(&theirs[SINCE], &now[SINCE])
}

/// A setting of the state as an order has it.
fn setting(key: &str, value: &Value) -> Value {
    match (key, value) {
        (WITHIN, limit) => limit.get("min").cloned().unwrap_or_else(|| json!(0)),
        (FOLDERS, Value::Array(folders)) => {
            let folders: Vec<&str> = folders.iter().filter_map(Value::as_str).collect();
            json!(folders.join("\n"))
        }
        _ => value.clone(),
    }
}

fn rows_of(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

impl Row {
    /// The item of `now` that it is, with its id.
    fn known<'a>(&'a self, now: &'a Value) -> Option<(&'a ItemId, &'a Value)> {
        let id = self.id.as_ref()?;
        let was = rows_of(now).find(|row| row["id"] == id.as_str())?;
        Some((id, was))
    }
}

/// An order about `item`, or for a new one.
fn change(name: &str, item: Option<&ItemId>, change: ListChange) -> (String, What) {
    let what = What::List {
        item: item.cloned(),
        change: Box::new(change),
        of: None,
        heard: None,
    };
    (format!("list.{name}"), what)
}

fn added(at: usize, row: &Row) -> (String, What) {
    let add = ListChange::Add(Added::new(row.text.clone()));
    change(&format!("{at}.add"), None, add)
}

/// What is said of an item that stays, where its text is another.
fn said(row: &Row, (id, was): (&ItemId, &Value)) -> Option<(String, What)> {
    (was["text"] != row.text).then(|| {
        let set = Changed {
            text: Some(row.text.clone()),
            ..Changed::default()
        };
        change(&format!("{id}.text"), Some(id), ListChange::Set(set))
    })
}

/// Why something in the item `sent` is left out that is otherwise than it `was`.
fn unheard(sent: &Value, (id, was): (&ItemId, &Value)) -> Option<String> {
    let differs = |key: &&&str| {
        let value = sent.get(**key);
        value.is_some_and(|value| *value != was[**key])
    };
    let others: Vec<&str> = NOT_HERE.iter().filter(differs).copied().collect();
    let others = (!others.is_empty()).then(|| others.join(", "))?;
    Some(format!(
        "Of an item only its text and its place can be changed: {id} has another {others}."
    ))
}

impl Edits {
    /// Nothing of it counts where the state is an old one, and that is said where it matters.
    fn of_state(self, since: &Value, now: &Value) -> Self {
        let is_empty = self.orders.is_empty() && self.left_out.is_empty();
        if since == now || is_empty {
            return self;
        }
        Self {
            orders: Vec::new(),
            left_out: vec![OLD.to_owned()],
        }
    }

    fn settings(&mut self, theirs: &Value, now: &Value) {
        let theirs = theirs.as_object().into_iter().flatten();
        let all = theirs.map(|(key, value)| (key, setting(key, value), setting(key, &now[key])));
        let others = all.filter(|(_, value, was)| value != was);
        self.orders.extend(others.map(|(key, value, _)| {
            let values = [(key.clone(), value)].into();
            (format!("set.{key}"), What::Set { values })
        }));
    }

    /// The program's list, where it has sent one.
    fn list(&mut self, theirs: &Value, now: &Value, list: &List) {
        let Some(rows) = theirs.as_array() else {
            return;
        };
        let rows = rows.iter().enumerate();
        let sent: Vec<ItemId> = rows
            .filter_map(|(at, sent)| self.row(at, sent, now))
            .collect();
        let is_open = |id: &ItemId| list.get(id).is_some_and(Item::is_open);
        let open = rows_of(now).filter_map(|row| Some(ItemId(row["id"].as_str()?.to_owned())));
        let (stay, gone): (Vec<_>, Vec<_>) = open.filter(is_open).partition(|id| sent.contains(id));
        self.orders.extend(gone.iter().map(|id| {
            let why = "taken off the list".to_owned();
            change(
                &format!("{id}.cancel"),
                Some(id),
                ListChange::Cancel { why },
            )
        }));
        let wanted: Vec<ItemId> = sent.into_iter().filter(is_open).collect();
        self.orders.extend(moved(&stay, &wanted));
    }

    /// One item of the program's list; its id where it is known.
    fn row(&mut self, at: usize, sent: &Value, now: &Value) -> Option<ItemId> {
        let Ok(row) = Row::deserialize(sent) else {
            let why = format!("Item {at} of the list has no text.");
            self.left_out.push(why);
            return None;
        };
        let known = row.known(now);
        let order = known.map_or_else(|| Some(added(at, &row)), |known| said(&row, known));
        self.orders.extend(order);
        self.left_out
            .extend(known.and_then(|known| unheard(sent, known)));
        known.map(|(id, _)| id.clone())
    }
}

/// The fewest moves that bring those of `now` into the order of `wanted`. From the end, so that what
/// one comes to stand before stands right already.
fn moved(now: &[ItemId], wanted: &[ItemId]) -> Vec<(String, What)> {
    let places = wanted
        .iter()
        .filter_map(|id| now.iter().position(|one| one == id));
    let places: Vec<usize> = places.collect();
    let rising = rising(&places);
    let next = wanted.iter().skip(1).map(Some).chain([None]);
    let all = wanted.iter().zip(next).zip(places);
    let moved: Vec<_> = all.filter(|(_, place)| !rising.contains(place)).collect();
    let moved = moved.into_iter().rev().map(|((id, next), _)| {
        let set = Changed {
            before: Some(next.cloned().map_or(Place::Last, Place::Before)),
            ..Changed::default()
        };
        change(&format!("{id}.place"), Some(id), ListChange::Set(set))
    });
    moved.collect()
}

/// The longest part of `places` that rises.
fn rising(places: &[usize]) -> BTreeSet<usize> {
    let mut all: Vec<Vec<usize>> = Vec::new();
    for place in places {
        let before = all.iter().filter(|one| one.last() < Some(place));
        let mut longest = before
            .max_by_key(|one| one.len())
            .cloned()
            .unwrap_or_default();
        longest.push(*place);
        all.push(longest);
    }
    let longest = all.into_iter().max_by_key(Vec::len);
    longest.unwrap_or_default().into_iter().collect()
}
