//! What the person says while a call takes long. The model reads it after the call, which may be in
//! an hour; so it is answered beside the work, with what runs at that moment in view. The work
//! itself learns with its next request what was said in its name.

use std::time::Duration;

use serde_json::json;

use super::At;
use super::aside::beside;
use crate::model::time::now_ms;
use crate::native::facts;
use crate::native::opinion::command_of;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Event, calls};
use crate::session::ids::ItemId;
use crate::session::reading::live;
use crate::session::word::{Answers, Word};

/// So long a call runs before the person is not left to wait for it.
const LONG: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 10_000 });

/// The key of the fact that says what the person has been answered.
const ANSWERED: &str = "beside";

/// What the person has said since the last request, and nobody has answered.
#[derive(Default)]
struct Waiting {
    said: Vec<(ItemId, String)>,
    /// What they were told beside this stretch of the work before.
    told: Vec<String>,
}

impl Waiting {
    fn of(events: &[&Event]) -> Self {
        let read = events.iter().rev().find_map(|event| match &event.body {
            Body::Replied { upto, .. } => Some(*upto),
            _ => None,
        });
        let read = read.unwrap_or_default();
        let mut all = Self::default();
        let since = events.iter().filter(|event| event.seq > read);
        since.for_each(|event| all.take(&event.body));
        all
    }

    fn take(&mut self, body: &Body) {
        match body {
            Body::Said {
                id,
                by: Author::Owner { .. },
                content,
            } => self.said.push((id.clone(), say_all(content))),
            Body::Rang(Word {
                text,
                answers: Answers::These(ids),
                ..
            }) => self.is_told(ids, text),
            _ => {}
        }
    }

    fn is_told(&mut self, ids: &[ItemId], text: &str) {
        let said = std::mem::take(&mut self.said).into_iter();
        let (had, left): (Vec<_>, Vec<_>) = said.partition(|(id, _)| ids.contains(id));
        self.said = left;
        let had: Vec<String> = had.into_iter().map(|(_, words)| words).collect();
        let had = had.join("\n\n");
        self.told
            .push(format!("The user: {had}\nYour answer: {text}"));
    }

    fn question(&self) -> String {
        let told = match self.told.join("\n\n") {
            told if told.is_empty() => told,
            told => format!("Said beside the work a moment ago:\n{told}\n\n"),
        };
        let said: Vec<&str> = self.said.iter().map(|(_, words)| words.as_str()).collect();
        let said = said.join("\n\n");
        format!(
            "The user writes while your last step still runs, and the work reads it only after that. Answer now in their chat, in a few words, from what is above and from what runs; call no tool. What they want done is done after the step: say so, and never that it is done already.\n\n{told}The user: {said}"
        )
    }
}

/// How long `id` has still to wait for its turn to be answered here: `None`, where that is not
/// needed, since a request has read it or something newer is answered along with it.
fn left(events: &[&Event], id: &ItemId, now: i64) -> Option<Duration> {
    if Waiting::of(events).said.last().map(|(id, _)| id) != Some(id) {
        return None;
    }
    let step = events.iter().rev();
    let mut step = step.filter(|event| matches!(event.body, Body::Replied { .. }));
    let ran = now.unsigned_abs().saturating_sub(step.next()?.at_ms);
    Some(LONG.saturating_sub(Duration::from_millis(ran)))
}

/// Until a call has run for so long that `id` is to be answered beside it: whether that comes.
async fn is_long(at: &At, id: &ItemId) -> Option<()> {
    let journal = &at.cx.journal;
    let mut grew = journal.follow();
    loop {
        while journal.running().is_empty() {
            if !journal.unanswered().contains(id) {
                return None;
            }
            grew.changed().await.ok()?;
        }
        let events = journal.history().await.ok()?;
        let left = left(&live(&events), id, now_ms())?;
        if left.is_zero() {
            return Some(());
        }
        tokio::time::sleep(left).await;
    }
}

/// Answer what the person has said as `id`, if a call keeps the model from it for long.
pub(super) async fn answers(at: At, id: ItemId) {
    if is_long(&at, &id).await.is_none() {
        return;
    }
    if let Err(why) = answer(&at).await {
        // The model reads it after the call, as it would have.
        tracing::info!(%why, "nothing was answered beside the work");
    }
}

async fn answer(at: &At) -> Result<(), String> {
    let events = at.cx.journal.history().await;
    let events = events.map_err(|error| error.to_string())?;
    let waiting = Waiting::of(&live(&events));
    let text = beside(at, &waiting.question()).await?;
    let journal = &at.cx.journal;
    // The turn may have ended with an answer of its own by now.
    let open = journal.unanswered();
    let ids: Vec<ItemId> = waiting.said.into_iter().map(|(id, _)| id).collect();
    if !ids.iter().any(|id| open.contains(id)) {
        return Ok(());
    }
    let fact = format!(
        "While your step ran, what the user wrote was answered beside the work, in your name: \"{text}\" Do what they want and what was promised there; repeat nothing of it."
    );
    let word = Word {
        answers: Answers::These(ids),
        ..Word::new(text.clone())
    };
    let bodies = [
        Body::Rang(word),
        facts::tell(ANSWERED, json!(text), fact, None),
    ];
    let written = bodies.into_iter().try_for_each(|body| {
        journal.append(body)?;
        Ok(())
    });
    written.map_err(|error: crate::session::log::LogError| error.to_string())
}

/// What runs at this moment, for a model that sees neither the calls nor what they print.
pub(super) fn running(at: &At, events: &[Event]) -> String {
    let journal = &at.cx.journal;
    let open = journal.running();
    let called = events.iter().rev().find_map(|event| match &event.body {
        Body::Replied { parts, .. } => Some(parts),
        _ => None,
    });
    let called = called.into_iter().flat_map(|parts| calls(parts));
    let others = called
        .filter(|call| open.contains(&call.id) && command_of(&call.name, &call.input).is_none());
    let others = others.map(|call| format!("a call of `{}`", call.name));
    let asks = journal.now().asks.into_iter();
    let asks = asks.map(|open| format!("the user's answer is waited for: {}", open.ask.title));
    let jobs = at.cx.jobs.at_work(&at.cx.piles);
    let all: Vec<String> = jobs.into_iter().chain(others).chain(asks).collect();
    if all.is_empty() {
        return String::new();
    }
    format!("At this moment:\n- {}\n\n", all.join("\n- "))
}
