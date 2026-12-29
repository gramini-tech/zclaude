//! What a change has broken: a file that cannot be read any more, and the errors that a language server
//! sees. A command that checks the change says more, so where one follows no server is asked.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::Changed;
use crate::native::code::{Broken, ERRORS, Question, Was, ending};
use crate::native::tools::{Cx, shown_path};
use crate::session::block::Block;

/// A longer file is a made one.
const LONGEST: usize = 1024 * 1024;
/// So many errors are told: the others mostly follow from them.
const TOLD: usize = 10;
/// What the way to the daemon and back takes at most.
const ON_THE_WAY: Duration = Duration::from_millis(300);

/// What follows a change.
pub(super) enum Next {
    /// The command that is to run then, as `shell` takes it.
    Run(Value),
    /// Ask what is broken now in files that were like this.
    Ask(Vec<Was>),
}

/// What is wrong with a file that could be read as data before this change, and now cannot.
pub(super) fn broken(path: &Path, old: &str, new: &str) -> Option<String> {
    if path.extension()? != "json" || new.trim().is_empty() {
        return None;
    }
    let reads = |text: &str| crate::model::jsonc::parse(text).is_some();
    if reads(new) || !(old.is_empty() || reads(old)) {
        return None;
    }
    let error = serde_json::from_str::<serde::de::IgnoredAny>(new).err()?;
    Some(format!("this is no JSON any more: {error}"))
}

/// The files that a server can say something about, as they were.
pub(super) fn asks(changed: &[Changed], cx: &Cx) -> Vec<Was> {
    let laws = cx.gate.laws();
    let is_known = |path: &PathBuf| ending(path).is_some_and(|its| laws.code.contains(&its));
    let there = changed.iter().filter(|one| one.now.is_some());
    there
        .filter(|one| is_known(&one.path))
        .map(|one| Was {
            path: one.path.clone(),
            text: one.texts().0,
        })
        .filter(|was| was.text.len() < LONGEST)
        .collect()
}

/// What a server says of them, if it says something in time.
pub(super) async fn told(files: Vec<Was>, cx: &Cx) -> Option<Block> {
    if files.is_empty() {
        return None;
    }
    let (own, asks) = (&cx.journal.opened().id, Question::Errors { files });
    let said = cx.team.knows(own, &asks, ERRORS + ON_THE_WAY).await?;
    let broken: Vec<Broken> = serde_json::from_value(said).ok()?;
    (!broken.is_empty()).then(|| Block::text(say(&broken, cx)))
}

fn say(broken: &[Broken], cx: &Cx) -> String {
    let by = broken.first().map_or("", |one| one.by.as_str());
    let mut text = format!("New errors after this change, as {by} sees them:");
    let all = broken
        .iter()
        .flat_map(|one| one.faults.iter().map(move |fault| (one, fault)));
    for (one, fault) in all.clone().take(TOLD) {
        let first = fault.text.lines().next().unwrap_or_default();
        let name = shown_path(&cx.cwd, &one.path);
        let _ = write!(text, "\n{name}:{}: {first}", fault.line);
    }
    let more = all.count().saturating_sub(TOLD);
    if more > 0 {
        let _ = write!(text, "\n[{more} more]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::cx;
    use super::*;
    use crate::native::code::Fault;

    #[test]
    fn the_first_errors_are_told_with_their_place_and_the_others_counted() {
        let (_dir, cx) = cx();
        let fault = |line: u64| Fault {
            line,
            text: format!("no name n{line}\nbecause"),
        };
        let broken = Broken {
            path: cx.cwd.join("a.go"),
            by: "gopls".to_owned(),
            faults: (1..=12).map(fault).collect(),
        };
        let text = say(&[broken], &cx);
        assert!(text.starts_with(
            "New errors after this change, as gopls sees them:\na.go:1: no name n1\na.go:2"
        ));
        assert!(text.ends_with("a.go:10: no name n10\n[2 more]"), "{text}");
    }
}
