//! A copy of the conversation as a session of its own: the original stays as it is, and either
//! goes on without the other. The files in the folder are the same for both.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::{At, folders};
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
    let title = if name.is_empty() {
        format!("{} (copy)", at.cx.journal.now().title)
    } else {
        name.to_owned()
    };
    let id = copied(at, &title, None)?;
    let said = format!(
        "Copied as \"{title}\". This session stays as it is; the copy goes on when you write in it (`cdeck resume {id}`). Both work on the same files."
    );
    Ok(vec![Block::text(said), link("the copy", title, id)])
}

/// Go on in another folder: what a session has read, may do and is taught belongs to its folder, so
/// that is a session of its own.
pub fn cd(at: &At, name: &str) -> Result<Vec<Block>, String> {
    if name.is_empty() {
        return Err(format!(
            "This session works in {}. To go on in another folder: /cd <folder>",
            at.cx.cwd.display()
        ));
    }
    let folder = folders::named(at, name)?;
    let title = at.cx.journal.now().title;
    let id = copied(at, &title, Some(&folder))?;
    let said = format!(
        "The conversation goes on in {} when you write in the session below (`cdeck resume {id}`). This one stays as it is.",
        folder.display()
    );
    Ok(vec![
        Block::text(said),
        link("the session there", title, id),
    ])
}

fn link(label: &str, text: String, session: SessionId) -> Block {
    let column = Column {
        label: label.to_owned(),
        unit: None,
    };
    let link = Ref::Session { session };
    Block::Table {
        columns: vec![column],
        rows: vec![vec![Cell::Link { text, link }]],
    }
}

fn copied(at: &At, title: &str, folder: Option<&Path>) -> Result<SessionId, String> {
    let journal = &at.cx.journal;
    let events = finished(at.events()?, journal);
    let has_reply = |event: &&Event| matches!(event.body, Body::Replied { .. });
    if !live(&events).iter().any(has_reply) {
        return Err("There is nothing to copy yet: no turn has ended here.".to_owned());
    }
    copy(journal, events, title, folder).map_err(|error| error.to_string())
}

/// The events as those of a session of its own.
fn made_over(mut events: Vec<Event>, id: &SessionId, folder: Option<&Path>) -> Vec<Event> {
    for event in &mut events {
        match &mut event.body {
            Body::Opened(opened) => {
                *opened = Opened {
                    id: id.clone(),
                    root: id.clone(),
                    parent: None,
                    // It takes nothing over: the original is still there.
                    moved_from: None,
                    room: None,
                    laid: None,
                    cwd: folder.unwrap_or(&opened.cwd).to_owned(),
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
fn parting(from: &SessionId, jobs: &[PileId], title: &str, folder: Option<&Path>) -> Vec<Body> {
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
    let where_to = match folder {
        Some(folder) => format!(
            "You work in {} from here on; what was said about files before is about the folder of the other session.",
            folder.display()
        ),
        None => "The other goes on in the same folder, so files may change under you.".to_owned(),
    };
    let text = format!(
        "The user has copied the conversation up to here into a session of its own, which this is. {where_to} The children of the other are not yours: start new ones."
    );
    told.push(facts::tell("forked", json!(from), text, None));
    told
}

fn copy(
    journal: &Journal,
    events: Vec<Event>,
    title: &str,
    folder: Option<&Path>,
) -> Result<SessionId, LogError> {
    let id = SessionId::fresh();
    let jobs = in_background(&live(&events));
    let events = made_over(events, &id, folder);
    copy::write(journal.home(), &id, &events, journal.piles())?;
    let copy = Journal::resume(journal.home(), &id)?;
    copy.void_all()?;
    wake::call_off(&copy, |_| true, "The conversation was copied")?;
    let told = parting(&journal.opened().id, &jobs, title, folder);
    told.into_iter()
        .try_for_each(|body| copy.append(body).map(|_| ()))?;
    Ok(id)
}
