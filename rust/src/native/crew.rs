//! Between the sessions of a team: what a lead says of a child's items, who goes on with one, and
//! whether that one fits its work. What happens by time alone is looked after in [`keeper`].

use serde_json::json;

use super::facts;
use super::team::{self, places::Place};
use super::tools::Cx;
use super::wake::now_ms;
use crate::model::kinds::Kind;
use crate::session::event::Author;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Added, Child, Item, List, ListChange, Owner, Stage, down};
use crate::session::order::What;
use crate::session::reading::live;

pub mod handing;
mod heard;
pub mod keeper;
pub mod person;

/// The child that is called `name`, by its letter or its id.
pub fn known(name: &str, cx: &Cx) -> Result<SessionId, String> {
    let name = name.trim();
    cx.journal.list(|list| {
        list.child(name).cloned().ok_or_else(|| {
            let names = list.children().values().map(|child| child.name.as_str());
            match names.collect::<Vec<_>>().join(", ").as_str() {
                "" => "This session has no children.".to_owned(),
                names => format!("There is no child {name}. There is {names}."),
            }
        })
    })
}

/// What a child is called here.
#[must_use]
pub fn letter(child: &SessionId, cx: &Cx) -> String {
    let name = |list: &List| list.children().get(child).map(|child| child.name.clone());
    cx.journal.list(name).unwrap_or_else(|| child.0.clone())
}

/// Send `words` to a child, which is at work from then on.
pub async fn lead<'a, F>(
    id: &SessionId,
    words: &str,
    cx: &'a Cx,
    order: impl FnOnce(&'a SessionId) -> F,
) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    let was_at_work = cx.journal.children_at_work().contains(id);
    if !was_at_work {
        let events = cx.journal.history().await;
        let events = events.map_err(|error| error.to_string())?;
        if let Some(why) = team::in_the_way(&live(&events), id, None, &cx.cwd) {
            return Err(why);
        }
        let outcome: String = words.trim().chars().take(200).collect();
        let value = json!({ "outcome": outcome });
        let told = facts::tell(&team::key(id), value, String::new(), None);
        cx.journal.append(told).map_err(|error| error.to_string())?;
    }
    let sent = order(&cx.journal.opened().id).await;
    if sent.is_err() && !was_at_work {
        let _ = team::call_off(&cx.journal, id, "");
    }
    sent
}

/// Say `change` to a child, of the item that is called `item` here, or of a new one.
async fn order(
    cx: &Cx,
    child: &SessionId,
    item: Option<&ItemId>,
    change: ListChange,
    of: Option<Author>,
) -> Result<(), String> {
    let name = letter(child, cx);
    let what = What::List {
        item: item.map(|item| down(&name, item)),
        change: Box::new(change.renamed(|item| down(&name, item))),
        of,
        heard: None,
    };
    let sent = cx.team.order(&cx.journal.opened().id, child, &what).await;
    sent.map_err(|why| format!("{name}: {why}"))
}

/// Whether a child has something to do because of `change`, also when it has answered already.
const fn wakes(change: &ListChange) -> bool {
    matches!(
        change,
        ListChange::Add(_) | ListChange::Start | ListChange::Verify { ok: false, .. }
    )
}

/// Whether nobody has the item after it, not even whoever had it.
const fn over(change: &ListChange) -> bool {
    matches!(change, ListChange::Cancel { .. } | ListChange::Give { .. })
}

/// Whether `change` can be said of `item`, or why not.
pub fn may(cx: &Cx, item: &Item, change: &ListChange, by: Option<&Author>) -> Result<(), String> {
    let may = cx.journal.list(|list| list.may(&item.id, change, by));
    may.map_err(|why| format!("{why}."))
}

/// Say `change` of `item`, here or to the child whose it is; what there is to add where that has
/// not taken it up.
pub async fn say_of(
    cx: &Cx,
    item: &Item,
    change: ListChange,
    by: Option<Author>,
) -> Result<Option<String>, String> {
    let Owner::Child(child) = &item.owner else {
        let said = cx.journal.say_of(&item.id, change, by);
        return said.map(|()| None).map_err(|why| format!("{why}."));
    };
    may(cx, item, &change, by.as_ref())?;
    let since = cx.journal.list(List::seq);
    let sent = |change| order(cx, child, Some(&item.id), change, by);
    if wakes(&change) {
        lead(child, item.text(), cx, |_| sent(change.clone())).await?;
    } else {
        sent(change.clone()).await?;
    }
    heard::comes_back(cx, child, &item.id, change, since).await
}

/// Whoever has it goes on with it.
async fn go_on(cx: &Cx, item: &Item, to: &str) -> Result<String, String> {
    let Owner::Child(child) = &item.owner else {
        return Err(format!("{} is yours already.", item.id));
    };
    let words = format!("Go on with {}: {}", down(to, &item.id), item.text());
    let me = &cx.journal.opened().id;
    lead(child, item.text(), cx, |_| cx.team.say(me, child, &words)).await?;
    Ok(format!("{to} goes on with {}.", item.id))
}

/// Put an item on a child's list.
pub async fn give(cx: &Cx, child: &SessionId, added: Added) -> Result<(), String> {
    let unfit = |list: &List| {
        let one = list.children().get(child)?;
        let its = list.items().iter();
        let mut its = its.filter(|item| item.owner == Owner::Child(child.clone()));
        let has_made = its
            .any(|item| item.stage != Stage::New && item.add.kind.is_some_and(Kind::changes_files));
        misfit(one, &added, has_made)
    };
    if let Some(why) = cx.journal.list(unfit) {
        return Err(why);
    }
    let words = added.text.clone();
    lead(child, &words, cx, |_| {
        order(cx, child, None, ListChange::Add(added), None)
    })
    .await
}

/// Why `child` cannot do this, whatever anybody thinks of it.
fn misfit(child: &Child, added: &Added, has_made: bool) -> Option<String> {
    let (name, kind) = (&child.name, added.kind?);
    if kind.needs_paths() && child.paths.is_empty() && added.paths.is_empty() {
        return Some(format!(
            "{name} changes no files, and {kind} does: name the `paths` that it may change for this, or choose another."
        ));
    }
    (kind == Kind::Review && has_made).then(|| {
        format!("{name} has changed files itself, and nobody reviews their own work: start a child for it.")
    })
}

/// What there is to weigh now that `item` is of another kind; empty where whoever has it fits.
pub async fn fits(cx: &Cx, item: &Item, kind: Kind) -> String {
    let places = cx.team.places(&cx.journal.opened().id).await;
    let (Some(places), Some(was)) = (places, item.add.kind) else {
        return String::new();
    };
    let (Some(old), Some(new)) = (places.get(&was), places.get(&kind)) else {
        return String::new();
    };
    let is_same = old.role == new.role && new.tier >= old.tier;
    if is_same || item.stage == Stage::New && item.owner == Owner::Here {
        return String::new();
    }
    let at =
        |kind: Kind, place: &Place| format!("{kind} is {} work, at {}", place.role, place.tier);
    let spent = cx.journal.list(|list| list.at(now_ms()).spent_ms(item)) / 60_000;
    format!(
        "\n{}; {}. {spent} min went into it: leave it where it is if most of it is done, else `set` it `to` another.",
        at(was, old),
        at(kind, new)
    )
}
