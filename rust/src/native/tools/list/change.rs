//! What is said of items that are on the list, and of the request.

use futures_util::future::OptionFuture;
use serde_json::json;

use super::hold::without_a_second_hold;
use super::input::{End, Note, Set, Verdict};
use super::more::granted;
use super::quote::speaker_of;
use super::{Said, effort_of, item_of, judged, line_of, named, rank_of};
use crate::native::crew;
use crate::native::opinion::Work;
use crate::native::tools::Cx;
use crate::session::event::{Author, Body, Event};
use crate::session::ids::ItemId;
use crate::session::list::{Added, Changed, Failure, Hold, How, Item, ListChange, short};
use crate::session::options::WITHIN;

/// Say `change` of an item, here or, where it is a child's, to that child.
pub(super) async fn tell(cx: &Cx, name: &str, change: ListChange, by: Option<Author>) -> Said {
    let item = item_of(cx, name)?;
    let more = crew::say_of(cx, &item, change, by).await?;
    Ok(line_of(cx, &item.id) + &more.unwrap_or_default())
}

pub(super) async fn start(item: &str, cx: &Cx) -> Said {
    tell(cx, item, ListChange::Start, None).await
}

pub(super) async fn set(set: Set, cx: &Cx) -> Said {
    let name = set.item.clone();
    let more = set.more.as_deref().map(|found| granted(&name, found, cx));
    let more = OptionFuture::from(more).await.transpose()?;
    let (changed, end) = meant(set, more.unwrap_or_default())?;
    let altered = changed.map(|changed| altered(&name, changed, cx));
    let altered = OptionFuture::from(altered).await.transpose()?;
    // Whoever goes on with it is told what was just said of it.
    let ended = end.map(|end| ended(&name, end, cx));
    let ended = OptionFuture::from(ended).await.transpose()?;
    Ok(ended.or(altered).unwrap_or_default())
}

/// What is otherwise with an item, and what takes it out of the hands of whoever has it.
fn meant(mut set: Set, more: Changed) -> Result<(Option<Changed>, Option<End>), String> {
    let (item, end) = (set.item.clone(), set.end());
    let changed = Some(changed(set, more)?).filter(|changed| *changed != Changed::default());
    if changed.is_none() && end.is_none() {
        return Err(format!("Say what is otherwise with {item}."));
    }
    Ok((changed, end))
}

async fn ended(name: &str, end: End, cx: &Cx) -> Said {
    let item = item_of(cx, name)?;
    match end {
        End::Give(to) => crew::handing::hand_over(cx, &item, to.trim()).await,
        End::Fail(why) => {
            let why = Failure::Cannot(why);
            tell(cx, &item.id.0, ListChange::Fail { why }, None).await
        }
        End::Cancel(why) => cancel(&item, why.trim().to_owned(), cx).await,
    }
}

async fn altered(name: &str, changed: Changed, cx: &Cx) -> Said {
    let item = item_of(cx, name)?;
    let (changed, more) = without_a_second_hold(&item, changed, cx);
    let said = changed.map(|changed| weighed(&item, changed, cx));
    let said = OptionFuture::from(said).await.transpose()?;
    Ok(said.unwrap_or_else(|| line_of(cx, &item.id)) + &more)
}

/// Say the change, with what follows from another kind of work.
async fn weighed(item: &Item, changed: Changed, cx: &Cx) -> Said {
    let kind = changed.kind.filter(|kind| item.add.kind != Some(*kind));
    let hint = OptionFuture::from(kind.map(|kind| crew::fits(cx, item, kind))).await;
    let said = tell(cx, &item.id.0, ListChange::Set(changed), None).await?;
    Ok(said + &hint.unwrap_or_default())
}

/// What `set` says, over what the item was given for its `more`.
fn changed(set: Set, more: Changed) -> Result<Changed, String> {
    let ids = |all: Vec<String>| all.iter().map(|id| id.trim().into()).collect();
    let hold = |why: String| Hold {
        why: why.trim().to_owned(),
        until_ms: None,
    };
    Ok(Changed {
        rank: rank_of(set.rank)?,
        kind: set.kind.as_deref().map(named).transpose()?,
        check: set.check.as_deref().and_then(How::parse),
        within_min: set.within.filter(|within| *within > 0).or(more.within_min),
        effort: more.effort.or(effort_of(set.effort.as_deref())?),
        needs: set.needs.map(ids),
        hold: set.hold.map(hold),
        status: set.status.as_deref().map(short),
        ..more
    })
}

pub(super) async fn verify(verdict: Verdict, cx: &Cx) -> Said {
    let item = item_of(cx, &verdict.item)?;
    let shown = verdict.shown.trim().to_owned();
    if shown.is_empty() {
        return Err(format!(
            "Say in `shown` what you looked at for {}.",
            item.id
        ));
    }
    let by = if item.add.check() == Some(&How::Reader) {
        How::Reader
    } else {
        How::Look
    };
    let change = ListChange::Verify {
        ok: verdict.ok,
        by: by.clone(),
        shown,
    };
    crew::may(cx, &item, &change, None)?;
    if verdict.ok {
        let since = item.moved;
        let is_read = by == How::Reader || is_an_answer(&item.add);
        let seen = cx.blocking(move |cx| judged(cx, |work| Ok(has_looked(work, since, is_read))));
        if !seen.await? {
            return Err(format!(
                "Nothing was looked at since {} was complete: read, run or have it judged first.",
                item.id
            ));
        }
    }
    tell(cx, &item.id.0, change, None).await
}

/// Whether a child's answer is all there is to look at, as the item changes no file.
fn is_an_answer(added: &Added) -> bool {
    let has_no_paths = added.paths.is_empty();
    added
        .kind
        .is_some_and(|kind| !kind.changes_files() || (has_no_paths && !kind.needs_paths()))
}

/// Whether anything was read or run after event `since`, or, for a reader's verdict, a child has
/// answered.
fn has_looked(work: &Work<'_>, since: u64, is_read: bool) -> bool {
    let mut after = work.events.iter().filter(|event| event.seq > since);
    let is_answer = |event: &&Event| {
        matches!(&event.body, Body::Said { id, by: Author::Session { session }, .. }
            if id.question_of(session).is_none())
    };
    if is_read && after.any(is_answer) {
        return true;
    }
    let mut steps = work.steps().iter();
    steps.any(|step| step.seq > since && matches!(step.name, "look" | "shell" | "web" | "more"))
}

async fn cancel(item: &Item, why: String, cx: &Cx) -> Said {
    // Whose words they are, it is their decision.
    let by = if item.add.words.is_some() {
        let quote = why.clone();
        cx.blocking(move |cx| speaker_of(cx, &quote)).await?
    } else {
        None
    };
    tell(cx, &item.id.0, ListChange::Cancel { why }, by).await
}

pub(super) fn limit(minutes: u32, cx: &Cx) -> Said {
    let values = [(WITHIN.to_owned(), json!(minutes))].into();
    let set = cx.journal.append(Body::Set { values });
    set.map_err(|error| error.to_string())?;
    Ok(format!("The request has {minutes} min from now."))
}

pub(super) fn noted(note: Note, cx: &Cx) -> Said {
    let is_said = |text: &String| !text.trim().is_empty();
    let text = Some(note.text).filter(is_said);
    let text = text.ok_or_else(|| "A note needs `text`.".to_owned())?;
    let body = Body::Noted {
        id: ItemId::fresh(),
        text: text.trim().to_owned(),
        when: note.when.filter(is_said),
    };
    cx.journal.append(body).map_err(|error| error.to_string())?;
    Ok("Noted.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::kinds::Kind;

    #[test]
    fn what_changes_no_file_is_looked_at_in_the_answer() {
        let of = |kind, paths: &[&str]| Added {
            paths: paths.iter().map(|&path| path.to_owned()).collect(),
            ..Added::new("it").of(kind)
        };
        assert!(is_an_answer(&of(Kind::Research, &[])));
        assert!(is_an_answer(&of(Kind::Operations, &[])));
        assert!(!is_an_answer(&of(Kind::Operations, &["deploy"])));
        assert!(!is_an_answer(&of(Kind::Development, &[])));
    }
}
