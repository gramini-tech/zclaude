//! A reply's calls: which of them run at the same time, and each from its start to its record.

use std::time::Instant;

use super::millis;
use crate::native::model::UNREADABLE;
use crate::native::opinion::Step;
use crate::native::opinion::checks::{self, stands::only_lints};
use crate::native::opinion::{command_of, is_scratch};
use crate::native::tools::{self, Cx, Done, Touch};
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Call, RunEnd};
use crate::session::log::LogError;

/// The calls in the order they are run: neighbours that change nothing in one group, each of the
/// others alone.
pub(super) fn groups(called: Vec<Call>) -> Vec<Vec<Call>> {
    let mut groups: Vec<Vec<Call>> = Vec::new();
    for call in called {
        match groups.last_mut() {
            Some(group) if is_apart(&call) && group.iter().all(is_apart) => group.push(call),
            _ => groups.push(vec![call]),
        }
    }
    groups
}

/// Whether a call may run beside others of its kind: one that reads, or a command that only lints.
fn is_apart(call: &Call) -> bool {
    let is_plain = || {
        let mut keys = ["from", "outside"].into_iter();
        call.name == "shell" && keys.all(|key| call.input.get(key).is_none())
    };
    let lints = || command_of(&call.name, &call.input).is_some_and(only_lints);
    is_reading(call) || (is_plain() && lints())
}

/// A call that has run and is on record.
pub(super) struct Ran {
    pub call: Call,
    pub said: String,
    pub how: RunEnd,
    /// It changed a file that is part of the work.
    pub has_changed: bool,
}

/// Run `call` and record it.
pub(super) async fn ran(call: Call, cx: Cx) -> Result<Ran, LogError> {
    let began = Instant::now();
    let done = run_one(&call, &cx).await;
    cx.cancel.unless_left().await;
    let ms = millis(began);
    let said = say_all(&done.shown);
    let judge = move |cx: &Cx| {
        let is_judged = !is_reading(&call);
        let notes = is_judged.then(|| judged(cx, &call, &done));
        (call, done, notes.unwrap_or_default())
    };
    let (call, mut done, notes) = cx.blocking(judge).await;
    let (lines, notes): (Vec<Block>, Vec<Body>) = notes.into_iter().unzip();
    done.shown.extend(lines);
    let has_changed = done.touched.iter().any(|one| !is_scratch(&one.path));
    let ran = Body::Ran {
        call: call.id.clone(),
        how: done.how.clone(),
        shown: done.shown,
        full: done.full,
        touched: done.touched,
    };
    cx.journal.append_timed(ran, Some(ms))?;
    for note in notes {
        cx.journal.append(note)?;
    }
    Ok(Ran {
        call,
        said,
        how: done.how,
        has_changed,
    })
}

/// What the checks say of a call that has just run: the lines for its result, and their records.
fn judged(cx: &Cx, call: &Call, done: &Done) -> Vec<(Block, Body)> {
    let laws = cx.gate.laws();
    let said = cx.past.judge(cx, |work| {
        let ours = checks::after(work, call, done);
        let ours = ours.iter().map(|note| (note.line(), note.body()));
        let now = Step::now(work, call, done);
        ours.chain(laws.signs.after(work, &now, &laws.places.root))
            .collect::<Vec<_>>()
    });
    let said = said.unwrap_or_default().into_iter();
    said.map(|(line, body)| (Block::text(line), body)).collect()
}

fn is_reading(call: &Call) -> bool {
    tools::find(&call.name).is_none_or(|t| t.touch(&call.input) <= Touch::Reach)
}

async fn run_one(call: &Call, cx: &Cx) -> Done {
    let Some(tool) = tools::find(&call.name) else {
        let names: Vec<&str> = tools::all().iter().map(|t| t.name()).collect();
        return Done::failed(format!(
            "There is no tool {:?}. There is {}.",
            call.name,
            names.join(", ")
        ));
    };
    if call.input.get(UNREADABLE).is_some() {
        return Done::failed(
            "The arguments were cut off or are not JSON, so nothing was done. Send them again, in smaller parts if they are long.",
        );
    }
    if cx.cancel.is_cancelled() {
        return Done::stopped();
    }
    let cx = Cx {
        call: Some(call.id.clone()),
        ..cx.clone()
    };
    cx.gate
        .perform(tool, Some(&call.id), &call.input, &cx)
        .await
}
