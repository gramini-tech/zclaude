//! What shows that an item is done: a call of this session, newer than the last change, and only as far
//! as that call shows; for a question, the answer.

use crate::native::opinion::{Shows, Step, Work, is_prose, is_scratch};
use crate::session::block::Block;
use crate::session::event::{Author, Body, Level, Listed, RunEnd};
use crate::session::ids::{CallId, ItemId};
use crate::session::list::ListChange;

/// The level in the word that the log has for it.
#[must_use]
pub fn word(level: Level) -> String {
    serde_json::json!(level)
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// A question is answered once the reply that holds the answer was written after it was asked.
pub fn answered(work: &Work<'_>, id: &ItemId) -> Result<(CallId, Level), String> {
    let added = work
        .events
        .iter()
        .position(|e| matches!(&e.body, Body::Listed(Listed { item, change: ListChange::Add(_), .. }) if item == id))
        .unwrap_or_default();
    // The reply that ends it holds its own call too, so its words count.
    let has_words = work.events.iter().skip(added).any(|e| match &e.body {
        Body::Replied { parts, .. } => parts.iter().any(
            |p| matches!(p, crate::session::event::Part::Text { text } if !text.trim().is_empty()),
        ),
        Body::Answered {
            by: Author::Owner { .. },
            ..
        } => true,
        _ => false,
    });
    if has_words {
        Ok((CallId("answer".to_owned()), Level::Observed))
    } else {
        Err(format!(
            "{id} is a question and stays open: only an answer ends it. Say `done` in the reply that has your answer."
        ))
    }
}

/// The level that a call shows.
fn level_of(step: &Step<'_>, after_release_or_run: bool) -> Option<Level> {
    if let Some(shows) = step.shows() {
        return Some(match shows {
            // A look at what it did, after it ran: its effect was read back.
            Shows::Read if after_release_or_run => Level::Observed,
            Shows::Read => return None,
            Shows::Build => Level::Compiles,
            Shows::Lint | Shows::Test => Level::Checked,
            Shows::Run => Level::Ran,
            Shows::Release => Level::Released,
        });
    }
    match step.name {
        "look" | "web" if after_release_or_run => Some(Level::Observed),
        "more" => Some(Level::Ran),
        _ => None,
    }
}

/// Whether a step changed something that a program is made of.
#[must_use]
pub fn changes_code<'a>(step: &Step<'a>) -> Vec<&'a str> {
    step.touched
        .iter()
        .map(|t| t.path.as_str())
        .filter(|path| is_code(path))
        .collect()
}

/// Whether a program is made of the file at `path`.
#[must_use]
pub fn is_code(path: &str) -> bool {
    !is_prose(path) && !is_scratch(path)
}

/// `#21: the tests, exit 0; red before in #4` names two outputs, and the newest is what shows it.
fn numbered(work: &Work<'_>, evidence: &str) -> Option<usize> {
    let named = evidence.split('#').skip(1).filter_map(|rest| {
        let end = rest.find(|c: char| !c.is_ascii_digit());
        let digits = rest.get(..end.unwrap_or(rest.len()))?;
        work.find(&format!("#{digits}"))
    });
    named.max()
}

/// A command as it is shown to be named: by the number of its output, and by its first words.
fn name_of(step: &Step<'_>) -> Option<String> {
    let command = step.command()?;
    let command = command.get(..command.floor_char_boundary(100));
    let number = step.shown.iter().find_map(|block| match block {
        Block::Output { pile, .. } => Some(format!("#{} ", pile.as_str())),
        _ => None,
    });
    Some(format!(
        "{}`{}`",
        number.unwrap_or_default(),
        command.unwrap_or_default()
    ))
}

/// That nothing is called so, with what could have been meant.
fn unknown(work: &Work<'_>, evidence: &str) -> String {
    let last = work.steps().iter().rev().filter_map(name_of).take(5);
    format!(
        "No command `{}` has ended. Name one as it was run, or by its number, or give `user:` and the words of the user that show it. The last ones: {}.",
        evidence.chars().take(80).collect::<String>(),
        last.collect::<Vec<_>>().join(", ")
    )
}

/// Why the step `at` shows nothing by now, if it does not.
fn against(work: &Work<'_>, at: usize, step: &Step<'_>) -> Option<String> {
    if *step.how != RunEnd::Ok {
        return Some(
            "did not succeed, so it shows nothing: fix what it found and run it again".to_owned(),
        );
    }
    if work.still_runs(step).is_some() {
        return Some(
            "still runs: wait for it (`shell` with `job` and `wait`) and name that".to_owned(),
        );
    }
    let later = work.steps().iter().skip(at + 1);
    let changed: Vec<&str> = later.flat_map(changes_code).collect();
    (!changed.is_empty()).then(|| {
        format!(
            "is older than the last change to {}: run the check again and name that",
            changed.join(", ")
        )
    })
}

/// The last look at something after event `since`: what shows a finding is where it was read, and
/// the words beside it say so.
#[must_use]
pub fn read_after(work: &Work<'_>, since: u64) -> Option<(CallId, Level)> {
    let mut steps = work.steps().iter().rev();
    let last = steps.find(|step| {
        let has_read = matches!(step.name, "look" | "shell" | "web" | "more");
        step.seq > since && has_read && *step.how == RunEnd::Ok
    });
    last.map(|step| (step.id.clone(), Level::Observed))
}

/// The call `evidence` names, and the level it shows. The error says what is missing.
pub fn shown_by(work: &Work<'_>, evidence: &str) -> Result<(CallId, Level), String> {
    let steps = work.steps();
    let named = work.find(evidence).or_else(|| numbered(work, evidence));
    let named = named.and_then(|at| Some((at, steps.get(at)?)));
    let (at, step) = named.ok_or_else(|| unknown(work, evidence))?;
    let why = against(work, at, step);
    why.map_or(Ok(()), |why| Err(format!("{evidence} {why}.")))?;
    let has_run = |step: &Step<'_>| *step.how == RunEnd::Ok && step.shows() >= Some(Shows::Run);
    let level = level_of(step, steps.iter().take(at).any(has_run));
    let level = level.ok_or_else(|| {
        format!(
            "{evidence} only reads, and nothing ran before it whose effect it could show: build, test or run it."
        )
    })?;
    Ok((step.id.clone(), level))
}
