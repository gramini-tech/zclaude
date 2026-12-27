//! A copy of the conversation as a session of its own: the original stays as it is, and either
//! goes on without the other. The files in the folder are the same for both.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::At;
use crate::native::recover::in_background;
use crate::native::{facts, wake};
use crate::session::block::{Block, Cell, Column, Ref};
use crate::session::copy;
use crate::session::event::{Body, Event, Opened};
use crate::session::ids::{PileId, SessionId};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::reading::{TITLE, live};

/// The events that a copy starts with: up to the prompt that is still being worked on. A child at
/// work keeps its prompt open, so the copy has none.
fn finished(mut events: Vec<Event>, journal: &Journal) -> Vec<Event> {
    let open = journal.unanswered();
    let is_open = |event: &Event| matches!(&event.body, Body::Said { id, .. } if open.contains(id));
    if let Some(at) = events.iter().position(is_open) {
        events.truncate(at);
    }
    events
}

pub fn fork(at: &At, name: &str) -> Result<Vec<Block>, String> {
    if at.cx.journal.opened().image.is_some() {
        return Err(
            "A session in a container cannot copy itself: its folder is all that it sees."
                .to_owned(),
        );
    }
    let journal = &at.cx.journal;
    let events = finished(at.events()?, journal);
    if !live(&events)
        .iter()
        .any(|event| matches!(event.body, Body::Replied { .. }))
    {
        return Err("There is nothing to copy yet: no turn has ended here.".to_owned());
    }
    let title = if name.is_empty() {
        format!("{} (copy)", journal.now().title)
    } else {
        name.to_owned()
    };
    let id = copy(journal, events, &title).map_err(|error| error.to_string())?;
    let column = |label: &str| Column {
        label: label.to_owned(),
        unit: None,
    };
    let link = Ref::Session {
        session: id.clone(),
    };
    Ok(vec![
        Block::text(format!(
            "Copied as \"{title}\". This session stays as it is; the copy goes on when you write in it (`cdeck attach {id}`). Both work on the same files."
        )),
        Block::Table {
            columns: vec![column("the copy")],
            rows: vec![vec![Cell::Link { text: title, link }]],
        },
    ])
}

/// The events as those of a session of its own.
fn made_over(mut events: Vec<Event>, id: &SessionId) -> Vec<Event> {
    for event in &mut events {
        match &mut event.body {
            Body::Opened(opened) => {
                *opened = Opened {
                    id: id.clone(),
                    root: id.clone(),
                    parent: None,
                    // It takes nothing over: the original is still there.
                    moved_from: None,
                    ..opened.clone()
                }
            }
            // The program's own record of the conversation is the original's.
            Body::Replied { kept, .. } => *kept = None,
            _ => {}
        }
    }
    events
}

/// What the copy is told of the session that it was made from.
fn parting(from: &SessionId, jobs: &[PileId], title: &str) -> Vec<Body> {
    let gone = |pile: &PileId| {
        let text = format!(
            "The background command #{pile} belongs to the conversation that this one was copied from: you hear no more of it here."
        );
        facts::tell(&facts::job(pile), Value::Bool(true), text, None)
    };
    let mut told: Vec<Body> = jobs.iter().map(gone).collect();
    told.push(Body::Set {
        values: BTreeMap::from([(TITLE.to_owned(), json!(title))]),
    });
    let text = "The user has copied the conversation up to here into a session of its own, which this is. The other goes on in the same folder, so files may change under you; its children are not yours: start new ones.";
    told.push(facts::tell("forked", json!(from), text.to_owned(), None));
    told
}

fn copy(journal: &Journal, events: Vec<Event>, title: &str) -> Result<SessionId, LogError> {
    let id = SessionId::fresh();
    let jobs = in_background(&live(&events));
    let events = made_over(events, &id);
    copy::write(journal.home(), &id, &events, journal.piles())?;
    let copy = Journal::resume(journal.home(), &id)?;
    copy.void_all()?;
    wake::call_off(&copy, |_| true, "The conversation was copied")?;
    let told = parting(&journal.opened().id, &jobs, title);
    told.into_iter()
        .try_for_each(|body| copy.append(body).map(|_| ()))?;
    Ok(id)
}
