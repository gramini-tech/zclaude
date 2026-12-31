//! A question beside the work. A model answers it from the conversation as it stands, which costs
//! little: what was said before is in the provider's cache. Nothing of it enters the conversation.

use super::waits::running;
use super::{At, Shown};
use crate::model::pool::blocking;
use crate::native::boot::settings::Settings;
use crate::native::cancel::Cancel;
use crate::native::compact::tokens;
use crate::native::drive::{Drive, Request, Wish};
use crate::native::model::NoReply;
use crate::native::turn;
use crate::session::block::Block;
use crate::session::event::{Body, Event, calls};
use crate::session::options::Chosen;
use crate::session::reading::{live, read};

/// What the ledger says that it was for.
pub const WHY: &str = "aside";
/// What `/recap` asks.
pub const RECAP: &str = "Where does this session stand? At most two sentences and 400 characters, for someone who comes back to it: what it is about, how far it is, and what comes next or waits for them.";
/// What the answer may have, in tokens.
const ROOM: u64 = 4096;

/// The conversation up to the last thing that is finished: a call that still runs has no result,
/// and the question is not to wait for it.
fn settled(events: &[Event]) -> Vec<&Event> {
    let mut events = live(events);
    let last = events.iter().rposition(
        |event| matches!(&event.body, Body::Replied { parts, .. } if calls(parts).next().is_some()),
    );
    let Some(at) = last else {
        return events;
    };
    let after = events.get(at..).unwrap_or_default();
    let Some(Body::Replied { parts, .. }) = after.first().map(|event| &event.body) else {
        return events;
    };
    let has_ended = |id| {
        let mut ran = after.iter();
        ran.any(|event| matches!(&event.body, Body::Ran { call, .. } if call == id))
    };
    if !calls(parts).all(|call| has_ended(&call.id)) {
        events.truncate(at);
    }
    events
}

/// The question as it stands at the end of the conversation.
fn worded(question: &str) -> Result<String, String> {
    if question.is_empty() {
        return Err("Say the question: /btw <question>".to_owned());
    }
    Ok(format!(
        "The user asks something on the side, while the work above goes on without it. Answer in words, briefly, from what is above and from what runs; call no tool. Where the answer is not in it say so, and mark what you add from memory as not looked up. Neither the question nor the answer stays in this conversation.\n\nThe question: {question}"
    ))
}

/// The model that the conversation is with, since it is the one that has it in its cache.
fn wish(at: &At, events: &[Event]) -> Wish {
    let chosen = read::<Chosen>(events);
    let settings = Settings::read(&at.places()).unwrap_or_default();
    Wish {
        tier: chosen.tier.unwrap_or_else(|| turn::TIER.to_owned()),
        effort: (chosen.effort).or_else(|| settings.effort().map(|effort| effort.to_string())),
    }
}

fn why_not(no: NoReply) -> String {
    match no {
        NoReply::Failed(fault) => fault.to_string(),
        NoReply::TooLong => "The conversation is too long to ask beside it: /compact first.".into(),
        NoReply::Cancelled(_) => "It was stopped.".to_owned(),
        NoReply::Program(plan) => format!("{plan} could not be used."),
    }
}

/// The answer to a question that a person asks on the side.
pub async fn ask(at: &At, question: &str) -> Shown {
    let text = beside(at, &worded(question)?).await?;
    Ok(vec![Block::text(text)])
}

/// What the model says to `say`, with the conversation as it stands and what runs now.
pub(super) async fn beside(at: &At, say: &str) -> Result<String, String> {
    let on_pool = at.clone();
    let events = blocking(move || on_pool.events()).await?;
    let mut window = at.window(&settled(&events))?;
    let wish = wish(at, &events);
    let say = format!("{}{say}", running(at, &events));
    let on_disk = at.cx.journal.settled().await;
    let on_disk = on_disk.map_err(|error| error.to_string())?;
    let request = Request {
        say: Some(&say),
        why: Some(WHY),
        ..Request::new(&wish, tokens(window.weight()), ROOM, on_disk)
    };
    let mut drive = Drive::new(at.asker.clone());
    // It is ended with the session, and by nothing before.
    let never = Cancel::default();
    let reply = drive.quietly(&mut window, &request, &never).await;
    let words = reply.map_err(why_not)?;
    let none = "The model gave no answer in words. Ask it in the conversation.";
    words
        .map(|text| text.trim().to_owned())
        .ok_or_else(|| none.to_owned())
}
