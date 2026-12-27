//! That an item is done, with what shows it.

use super::evidence::{answered, shown_by, word};
use super::input::Claim;
use super::{LIMIT, Said, item_of, judged, line_of};
use crate::native::crew;
use crate::native::tools::Cx;
use crate::native::tools::shell::quietly;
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
    let proof = proof_of(&item, evidence, cx).await?;
    cx.journal.prove(&item.id, proof).map_err(|why| match why {
        Unlisted::Refused(why) => format!("{why}."),
        Unlisted::Log(error) => error.to_string(),
    })?;
    if item.add.check() == Some(&How::User) {
        crew::person::ask(&item, cx)?;
    }
    Ok(line_of(cx, &item.id))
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
    match item.add.check().and_then(How::command) {
        Some(command) => by_command(item, command, cx).await,
        None => by_evidence(item, evidence, cx).await,
    }
}

/// The check of an item: its last run counts where nothing has changed since.
async fn by_command(item: &Item, command: &str, cx: &Cx) -> Result<Proof, String> {
    let run = command.to_owned();
    let seen = cx.blocking(move |cx| judged(cx, |work| shown_by(work, &run)));
    let (evidence, level) = if let Ok(shown) = seen.await {
        shown
    } else {
        let (is_ok, output) = quietly(command, LIMIT, cx).await;
        if !is_ok {
            return Err(format!(
                "{} is not done: `{command}` does not succeed.\n{output}",
                item.id
            ));
        }
        (CallId("check".to_owned()), Level::Checked)
    };
    Ok(Proof {
        done: ListChange::Done { evidence, level },
        by: Some(How::Run(command.to_owned())),
        shown: "its check passes".to_owned(),
    })
}

async fn by_evidence(item: &Item, evidence: Option<String>, cx: &Cx) -> Result<Proof, String> {
    let evidence = evidence.unwrap_or_default().trim().to_owned();
    let id = item.id.clone();
    let is_question = item.add.is_question();
    if evidence.is_empty() && !is_question {
        return Err(format!(
            "{id} stays open: give `evidence`, the command that showed it, or what you looked at."
        ));
    }
    let is_child = cx.journal.opened().parent.is_some();
    let named = evidence.clone();
    let shown = cx.blocking(move |cx| {
        judged(cx, |work| {
            if is_question {
                answered(work, &id)
            } else {
                shown_by(work, &named)
            }
        })
    });
    let (call, level) = shown.await?;
    // What only a look shows is for somebody else to look at, where there is somebody.
    let by = match item.add.check() {
        Some(How::Answer) => Some(How::Answer),
        Some(How::Reader | How::User) => None,
        Some(How::Look) if is_child => None,
        _ => Some(How::Look),
    };
    let shown = if is_question {
        "answered".to_owned()
    } else {
        format!(
            "{}: {}",
            word(level),
            evidence.chars().take(100).collect::<String>()
        )
    };
    Ok(Proof {
        done: ListChange::Done {
            evidence: call,
            level,
        },
        by,
        shown,
    })
}
