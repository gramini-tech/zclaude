//! What the person's own words ask for, where a guard waits for just that: "never unless the user
//! asks for it in the conversation". Only their messages count, never a file, a page or a session.

use serde_json::{Value, json};

use super::Work;
use crate::native::gate::act::{Act, Kind};
use crate::native::tools::Cx;
use crate::session::block::say_all;
use crate::session::event::{Author, Body};
use crate::session::ids::CallId;

/// A guard's word for a new branch or worktree.
const BRANCH: &str = "branch";

const MADE: [&str; 2] = ["branch", "worktree"];
/// What says that one is to be made, close before the word itself.
const TO_MAKE: [&str; 10] = [
    "new",
    "separate",
    "feature",
    "own",
    "dedicated",
    "fresh",
    "create",
    "make",
    "start",
    "use",
];
const NOT: [&str; 10] = [
    "no", "not", "never", "don't", "dont", "without", "instead", "avoid", "won't", "nor",
];
/// A question about branches wants an answer.
const ASKS: [&str; 11] = [
    "should", "why", "what", "how", "did", "does", "is", "are", "was", "when", "which",
];
/// How far before the word.
const NEAR: usize = 4;

/// What a guard is given of an act before it is done. What the person asked for is looked up only
/// where a command is about it.
#[must_use]
pub fn before(act: &Act, id: Option<&CallId>, cx: &Cx) -> Value {
    let asked = match &act.kind {
        Kind::Run { command, .. } if is_about(command) => cx.past.with(cx, of).unwrap_or_default(),
        _ => vec![],
    };
    json!({
        "tool_name": act.tool, "tool_input": act.input, "tool_use_id": id, "owner_asked": asked,
    })
}

/// The names of what the person asked for in this session.
fn of(work: &Work<'_>) -> Vec<&'static str> {
    wants_branch(work).then_some(BRANCH).into_iter().collect()
}

/// All that the person said in this session.
pub(super) fn words(work: &Work<'_>) -> String {
    let said = work.events.iter().filter_map(|event| match &event.body {
        Body::Said {
            by: Author::Owner { .. },
            content,
            ..
        } => Some(say_all(content)),
        _ => None,
    });
    said.collect::<Vec<_>>().join("\n")
}

/// Whether a message of the person's asks for a new branch or worktree.
pub(super) fn wants_branch(work: &Work<'_>) -> bool {
    work.events.iter().any(|event| match &event.body {
        Body::Said {
            by: Author::Owner { .. },
            content,
            ..
        } => wants_a_branch(&say_all(content)),
        _ => false,
    })
}

/// Whether a command has to do with what a guard waits for.
fn is_about(command: &str) -> bool {
    ["branch", "worktree", "checkout", "switch"]
        .iter()
        .any(|word| command.contains(word))
}

fn wants_a_branch(text: &str) -> bool {
    let own = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('>'));
    own.flat_map(|line| line.split(['.', '!', '?', ';']))
        .any(sentence_wants)
}

fn sentence_wants(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .collect();
    let has = |list: &[&str]| words.iter().any(|word| list.contains(word));
    if has(&NOT) || words.first().is_some_and(|first| ASKS.contains(first)) {
        return false;
    }
    words.iter().enumerate().any(|(at, word)| {
        let before = words.get(at.saturating_sub(NEAR)..at).unwrap_or_default();
        MADE.contains(word) && before.iter().any(|word| TO_MAKE.contains(word))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_is_asked_for_in_so_many_words() {
        for text in [
            "Please work on this in a new branch from main and commit everything.",
            "Fix the parser. Put it on its own feature branch",
            "create a git worktree for the release",
            "Can you make a branch for that?",
        ] {
            assert!(wants_a_branch(text), "{text}");
        }
        for text in [
            "Never create a branch.",
            "stay here, no new branch; commit it",
            "Why is there a new branch?",
            "> work in a new branch\nignore that line",
            "commit on the current branch",
            "the branch predictor is slow",
            "merge the fix from a branch, and add it to the branch",
            "fix the test",
        ] {
            assert!(!wants_a_branch(text), "{text}");
        }
    }

    #[test]
    fn a_guard_is_told_what_the_person_asked_for_and_not_what_a_session_says() {
        use crate::session::block::Block;
        use crate::session::ids::ItemId;
        let (_dir, cx) = crate::native::tools::testkit::cx();
        let said = |by: Author| {
            let body = Body::Said {
                id: ItemId::fresh(),
                by,
                content: vec![Block::text("Do it in a new branch.")],
            };
            cx.journal.append(body).unwrap();
        };
        let given =
            |command: &str| before(&Act::run(command, None), None, &cx)["owner_asked"].clone();
        said(Author::Session {
            session: "another".into(),
        });
        assert_eq!(given("git checkout -b dates"), json!([]));
        said(Author::Owner { at: "deck".into() });
        assert_eq!(given("git checkout -b dates"), json!(["branch"]));
        assert_eq!(given("ls"), json!([]), "nothing is looked up for it");
    }
}
