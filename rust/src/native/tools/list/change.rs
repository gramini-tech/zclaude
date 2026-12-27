//! What is said of items that are on the list, and of the request.

use futures_util::future::OptionFuture;
use serde_json::json;

use super::input::{End, Note, Set, Verdict};
use super::{Said, item_of, judged, line_of, named, rank_of};
use crate::native::crew;
use crate::native::opinion::Work;
use crate::native::tools::Cx;
use crate::session::event::{Author, Body, Event};
use crate::session::handoff::said_until;
use crate::session::ids::ItemId;
use crate::session::list::{Changed, Failure, Hold, How, Item, ListChange, short, words};
use crate::session::options::WITHIN;

/// Say `change` of an item, here or, where it is a child's, to that child.
async fn tell(cx: &Cx, name: &str, change: ListChange, by: Option<Author>) -> Said {
    let item = item_of(cx, name)?;
    crew::say_of(cx, &item, change, by).await?;
    Ok(line_of(cx, &item.id))
}

pub(super) async fn start(item: &str, cx: &Cx) -> Said {
    tell(cx, item, ListChange::Start, None).await
}

pub(super) async fn set(set: Set, cx: &Cx) -> Said {
    let name = set.item.clone();
    let (changed, end) = meant(set)?;
    let altered = changed.map(|changed| altered(&name, changed, cx));
    let altered = OptionFuture::from(altered).await.transpose()?;
    // Whoever goes on with it is told what was just said of it.
    let ended = end.map(|end| ended(&name, end, cx));
    let ended = OptionFuture::from(ended).await.transpose()?;
    Ok(ended.or(altered).unwrap_or_default())
}

/// What is otherwise with an item, and what takes it out of the hands of whoever has it.
fn meant(mut set: Set) -> Result<(Option<Changed>, Option<End>), String> {
    let (item, end) = (set.item.clone(), set.end());
    let changed = Some(changed(set)?).filter(|changed| *changed != Changed::default());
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
    let kind = changed.kind.filter(|kind| item.add.kind != Some(*kind));
    let hint = OptionFuture::from(kind.map(|kind| crew::fits(cx, &item, kind))).await;
    let said = tell(cx, &item.id.0, ListChange::Set(changed), None).await?;
    Ok(said + &hint.unwrap_or_default())
}

fn changed(set: Set) -> Result<Changed, String> {
    let ids = |all: Vec<String>| all.iter().map(|id| id.trim().into()).collect();
    let hold = |why: String| Hold {
        why: why.trim().to_owned(),
        until_ms: None,
    };
    Ok(Changed {
        rank: rank_of(set.rank)?,
        kind: set.kind.as_deref().map(named).transpose()?,
        check: set.check.as_deref().and_then(How::parse),
        within_min: set.within.filter(|within| *within > 0),
        needs: set.needs.map(ids),
        hold: set.hold.map(hold),
        status: set.status.as_deref().map(short),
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
        // What changes no file is in the child's answer.
        let is_an_answer = item.add.kind.is_some_and(|kind| !kind.changes_files());
        let is_read = by == How::Reader || is_an_answer;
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

/// Who wrote these words to this session, if whoever leads it did.
pub(super) fn speaker_of(cx: &Cx, quote: &str) -> Result<Option<Author>, String> {
    let quoted = words(quote);
    let has = |text: &str| {
        let text = words(text);
        !quoted.is_empty() && text.windows(quoted.len()).any(|run| run == quoted)
    };
    let parent = cx.journal.opened().parent.clone();
    judged(cx, |work| {
        let by = work
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.body {
                Body::Said { by, content, .. } if by.leads(parent.as_ref()) => {
                    has(&crate::session::block::say_all(content)).then(|| by.clone())
                }
                Body::Answered { by, value, .. } if by.leads(parent.as_ref()) => {
                    has(&value.to_string()).then(|| by.clone())
                }
                _ => None,
            });
        // What was said before the work moved here has no line of its own any more.
        let moved = || {
            let said = said_until(&work.events, u64::MAX);
            let at = "before".to_owned();
            said.iter()
                .any(|text| has(text))
                .then_some(Author::Owner { at })
        };
        Ok(by.or_else(moved))
    })
}
