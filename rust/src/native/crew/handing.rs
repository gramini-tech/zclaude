//! An item that somebody else goes on with: a child, whoever leads, or whoever had it, once more.

use super::{give, go_on, known, say_of};
use crate::native::tools::Cx;
use crate::native::wake::now_ms;
use crate::session::event::Body;
use crate::session::ids::SessionId;
use crate::session::list::{Added, Item, LEAD, List, ListChange, Owner, Stage, State};

/// So often an item goes from one child to another; then the lead does it, or asks.
const HANDS: usize = 2;

/// How whoever had `item` left it, in a line for whoever goes on with it.
fn attempt(list: &List, item: &Item, placed: Option<&str>) -> Option<String> {
    let at = placed.map(|tier| format!(" ({tier})")).unwrap_or_default();
    let how = item.left_off()?;
    Some(format!("{}{at}: {how}", list.name_of(&item.owner)))
}

/// The item that goes on with `item`: the same work, with what was found out about it.
fn next_of(list: &List, item: &Item, placed: Option<&str>) -> Added {
    let mut next = Added {
        from: Some(item.id.clone()),
        spent_ms: list.at(now_ms()).spent_ms(item),
        frame: item
            .add
            .frame
            .clone()
            .or_else(|| list.frame().map(Into::into)),
        ..item.add.clone()
    };
    next.tried.extend(attempt(list, item, placed));
    next
}

/// Give `item` to the child that is called `to`, or to whoever leads.
pub async fn hand_over(cx: &Cx, item: &Item, to: &str) -> Result<String, String> {
    let is_childs = cx.journal.opened().parent.is_some();
    let owner = cx.journal.list(|list| list.name_of(&item.owner).to_owned());
    match to {
        _ if is_childs => hand_back(cx, item, to).await,
        _ if owner == to => go_on(cx, item, to).await,
        LEAD => take_over(cx, item).await,
        _ => pass_on(cx, item, to).await,
    }
}

async fn hand_back(cx: &Cx, item: &Item, to: &str) -> Result<String, String> {
    if !item.says_how_far() {
        return Err(format!(
            "Say in `status`, in the same change, how far {} is: whoever goes on with it starts from that.",
            item.id
        ));
    }
    let give = ListChange::Give { to: to.to_owned() };
    say_of(cx, item, give, None).await?;
    Ok(format!("{} is given back.", item.id))
}

async fn take_over(cx: &Cx, item: &Item) -> Result<String, String> {
    let next = taken_over(cx, item).await?;
    let id = cx.journal.put(next, None);
    let id = id.map_err(|why| format!("{why}."))?;
    given(cx, item, LEAD).await?;
    Ok(format!("{} is yours now, as {id}.", item.id))
}

async fn pass_on(cx: &Cx, item: &Item, to: &str) -> Result<String, String> {
    let child = known(to, cx)?;
    let next = goes_on(cx, item).await?;
    give(cx, &child, next).await?;
    given(cx, item, to).await?;
    Ok(format!("{} is given to {to}.", item.id))
}

/// Whoever had `item` is told that `to` goes on with it. Where this is cut short the keeper does it:
/// for a moment two have the item, and never nobody. Where the keeper was first, it is done.
pub async fn given(cx: &Cx, item: &Item, to: &str) -> Result<(), String> {
    let give = ListChange::Give { to: to.to_owned() };
    let said = say_of(cx, item, give, None).await;
    let is_given = cx.journal.list(|list| {
        let now = list.get(&item.id);
        now.is_some_and(|item| item.stage == Stage::Given)
    });
    if is_given { Ok(()) } else { said.map(|_| ()) }
}

/// The item with which somebody else goes on with this one, if it may be given away.
async fn taken_over(cx: &Cx, item: &Item) -> Result<Added, String> {
    let give = ListChange::Give { to: String::new() };
    let (may, state) = cx.journal.list(|list| {
        let may = list.may(&item.id, &give, None);
        (may, list.at(now_ms()).state(item))
    });
    // One that was given back is over for whoever had it.
    if state != State::Orphaned {
        may.map_err(|why| format!("{why}."))?;
    }
    let tier = placed(cx, &item.owner).await;
    Ok(cx.journal.list(|list| next_of(list, item, tier.as_deref())))
}

/// The same for a child, which it goes to only so often.
pub async fn goes_on(cx: &Cx, item: &Item) -> Result<Added, String> {
    if cx.journal.list(|list| list.hands(&item.id)) >= HANDS {
        return Err(format!(
            "{} has changed hands {HANDS} times: do it yourself, or ask.",
            item.id
        ));
    }
    taken_over(cx, item).await
}

/// The key of the fact that says where the router placed a child.
#[must_use]
pub fn placed_key(child: &SessionId) -> String {
    format!("placed.{child}")
}

/// The tier that the router placed the owner of an item at.
async fn placed(cx: &Cx, owner: &Owner) -> Option<String> {
    let Owner::Child(child) = owner else {
        return None;
    };
    let key = placed_key(child);
    let events = cx.journal.history().await.ok()?;
    events.iter().rev().find_map(|event| match &event.body {
        Body::Told { key: of, value, .. } if *of == key => {
            Some(value.get("tier")?.as_str()?.to_owned())
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_item_that_the_keeper_gave_away_first_is_given() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        let added = Added {
            text: "the lexer".to_owned(),
            ..Added::default()
        };
        let id = cx.journal.put(added, None).unwrap();
        let seen = cx.journal.list(|list| list.get(&id).unwrap().clone());
        given(&cx, &seen, "a").await.unwrap();
        given(&cx, &seen, "a").await.unwrap();
        let end = ListChange::Cancel {
            why: "no longer wanted".to_owned(),
        };
        let other = cx.journal.put(seen.add, None).unwrap();
        let seen = cx.journal.list(|list| list.get(&other).unwrap().clone());
        cx.journal.say_of(&other, end, None).unwrap();
        assert!(given(&cx, &seen, "a").await.is_err());
    }
}
