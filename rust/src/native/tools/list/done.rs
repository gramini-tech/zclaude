//! That an item is done, with what shows it.

use serde_json::json;

use super::evidence::{answered, read_after, shown_by, word};
use super::input::Claim;
use super::quote::said_after;
use super::ran::last_run;
use super::{LIMIT, Said, item_of, judged, line_of};
use crate::model::kinds::Kind;
use crate::native::crew;
use crate::native::gate::hooks::DONE;
use crate::native::opinion::Work;
use crate::native::tools::Cx;
use crate::native::tools::shell::{Came, quietly};
use crate::session::event::Level;
use crate::session::ids::CallId;
use crate::session::journal::{Proof, Unlisted};
use crate::session::list::{How, Item, ListChange, Stage};

pub(super) async fn done(claim: Claim, cx: &Cx) -> Said {
    let (name, evidence) = match claim {
        Claim::Item(item) => (item, None),
        Claim::Shown { item, evidence } => (item, evidence),
    };
    let item = item_of(cx, &name)?;
    may_be_done(&item)?;
    let proof = proven(&item, evidence, cx).await?;
    cx.journal.prove(&item.id, proof).map_err(|why| match why {
        Unlisted::Refused(why) => format!("{why}."),
        Unlisted::Log(error) => error.to_string(),
    })?;
    if item.add.check() == Some(&How::User) {
        crew::person::ask(&item, cx)?;
    }
    Ok(line_of(cx, &item.id))
}

/// What shows that it is done, unless a hook does not have it so.
async fn proven(item: &Item, evidence: Option<String>, cx: &Cx) -> Result<Proof, String> {
    let proof = proof_of(item, evidence, cx).await?;
    let about = || json!({ "task_id": item.id, "task_subject": item.add.text, "task_description": item.add.words });
    let heard = cx.gate.told(DONE, "", about, cx).await;
    if heard.denies() {
        let (id, why) = (&item.id, heard.reason);
        return Err(format!("{id} is not done: a hook refused it: {why}"));
    }
    Ok(proof)
}

fn may_be_done(item: &Item) -> Result<(), String> {
    let is_open = item.stage == Stage::Going || item.stage.after(&ListChange::Start).is_some();
    if item.id.parts().is_some() {
        Err(format!(
            "{} is another's: `verify` it once it is complete.",
            item.id
        ))
    } else if is_open {
        Ok(())
    } else {
        Err(format!("{} is {}.", item.id, item.stage.word()))
    }
}

async fn proof_of(item: &Item, evidence: Option<String>, cx: &Cx) -> Result<Proof, String> {
    if item.add.kind == Some(Kind::Product) {
        return Ok(by_frame(item, evidence, cx));
    }
    match item.add.check().and_then(How::command) {
        Some(command) => by_command(item, command, cx).await,
        None => by_evidence(item, evidence, cx).await,
    }
}

/// What product settles is its own evidence; the list refuses it where a part is missing.
fn by_frame(item: &Item, frame: Option<String>, cx: &Cx) -> Proof {
    Proof {
        done: ListChange::Done {
            evidence: CallId("frame".to_owned()),
            level: Level::Observed,
            frame: frame.map(Into::into),
        },
        by: seen_by(item, cx.journal.opened().parent.is_some()),
        shown: "settled".to_owned(),
    }
}

/// The last run of a check, where it passed and nothing has changed since.
fn passed(work: &Work<'_>, command: &str) -> Option<(CallId, Level)> {
    let (step, _) = last_run(work, command).filter(|(_, is_ok)| *is_ok)?;
    shown_by(work, step.id.as_str()).ok()
}

/// The check of an item: its last run counts where nothing has changed since.
async fn by_command(item: &Item, command: &str, cx: &Cx) -> Result<Proof, String> {
    let run = command.to_owned();
    let seen = cx.blocking(move |cx| cx.past.with(cx, |work| passed(work, &run)));
    let (evidence, level) = if let Ok(Some(shown)) = seen.await {
        shown
    } else {
        let (came, output) = quietly(command, LIMIT, cx).await;
        if came != Came::Passed {
            let (words, advice) = came.words();
            return Err(format!(
                "{} is not done: `{command}` {words}. {advice}\n{output}",
                item.id
            ));
        }
        (CallId("check".to_owned()), Level::Checked)
    };
    Ok(Proof {
        done: ListChange::done(evidence, level),
        by: Some(How::Run(command.to_owned())),
        shown: "its check passes".to_owned(),
    })
}

/// Before words that the user wrote, as evidence.
const USER: &str = "user:";

async fn by_evidence(item: &Item, evidence: Option<String>, cx: &Cx) -> Result<Proof, String> {
    let evidence = evidence.unwrap_or_default().trim().to_owned();
    if evidence.is_empty() && !item.add.is_question() {
        return Err(format!(
            "{} stays open: give `evidence`, the command that showed it, what you looked at, or `{USER}` and the words of the user that show it.",
            item.id
        ));
    }
    let is_child = cx.journal.opened().parent.is_some();
    let (one, named) = (item.clone(), evidence.clone());
    let shown = cx.blocking(move |cx| shown_for(cx, &one, &named));
    let (evidence_call, level) = shown.await.map_err(|why| {
        let is_given = is_child && item.by.is_some() && item.add.check().is_none();
        if is_given {
            format!("{why} Or end your turn: your answer completes {}.", item.id)
        } else {
            why
        }
    })?;
    let shown = if item.add.is_question() {
        "answered".to_owned()
    } else {
        let start: String = evidence.chars().take(100).collect();
        format!("{}: {start}", word(level))
    };
    Ok(Proof {
        done: ListChange::done(evidence_call, level),
        by: seen_by(item, is_child),
        shown,
    })
}

/// Whether its result is what was found, and no change to anything.
fn is_finding(item: &Item) -> bool {
    item.add.kind.is_some_and(|kind| !kind.changes_files())
}

/// The call or the words that show an item, and how much they show.
fn shown_for(cx: &Cx, item: &Item, evidence: &str) -> Result<(CallId, Level), String> {
    let parent = cx.journal.opened().parent.clone();
    judged(cx, |work| {
        if item.add.is_question() {
            return answered(work, &item.id);
        }
        let Some(quote) = evidence.strip_prefix(USER) else {
            let found = is_finding(item).then(|| read_after(work, item.begun));
            return shown_by(work, evidence).or_else(|why| found.flatten().ok_or(why));
        };
        // What was said before it was on the list asked for it, and shows nothing.
        said_after(work, parent.as_ref(), quote, item.added)
            .map(|_| (CallId("said".to_owned()), Level::Observed))
            .ok_or_else(|| {
                format!(
                    "The user has not written \"{}\" since {} was added.",
                    quote.trim(),
                    item.id
                )
            })
    })
}

/// Who verifies an item that no command does. What only a look shows is for somebody else to look
/// at, where there is somebody.
fn seen_by(item: &Item, is_child: bool) -> Option<How> {
    match item.add.check() {
        Some(How::Answer) => Some(How::Answer),
        Some(How::Reader | How::User) => None,
        Some(How::Look) if is_child => None,
        _ => Some(How::Look),
    }
}
