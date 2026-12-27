//! What the session's calls did, for a model that judges it from outside.

use std::collections::BTreeSet;

use super::super::{Job, Step, Work, is_scratch};
use super::cut;
use crate::native::tools::{self, Touch};
use crate::session::event::RunEnd;

const COMMANDS: usize = 40;
const RESULT: usize = 600;
const INPUT: usize = 200;
const FILES: usize = 100;

/// The end of a command's output says how it went.
fn tail(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

/// The files that the session's calls changed, one a line: an edit is no command, and is known.
fn files_changed(work: &Work<'_>) -> String {
    let touched = work.steps().iter().flat_map(|s| s.touched);
    let paths: BTreeSet<&str> = touched.map(|t| t.path.as_str()).collect();
    let mut lines: Vec<&str> = paths.iter().copied().take(FILES).collect();
    if paths.len() > FILES {
        lines.push("(and more)");
    }
    lines.join("\n")
}

fn in_words(how: &RunEnd) -> String {
    match how {
        RunEnd::Ok => "succeeded".to_owned(),
        RunEnd::Failed { exit: Some(code) } => format!("failed with exit {code}"),
        RunEnd::Failed { exit: None } => "failed".to_owned(),
        RunEnd::Denied(_) => "was refused".to_owned(),
        RunEnd::Stopped => "was stopped".to_owned(),
        RunEnd::TimedOut => "timed out".to_owned(),
        RunEnd::Unknown => "ended unknown".to_owned(),
    }
}

/// A command with its result. One that went on beside the session has only the result it got later.
fn command(work: &Work<'_>, step: &Step<'_>, command: &str) -> String {
    let (how, said) = match work.job(step) {
        None => (in_words(step.how), step.said()),
        Some(Job::Runs) => ("still running, without a result".to_owned(), step.said()),
        Some(Job::Ended(said)) => ("went on in the background until it ended".to_owned(), said),
    };
    format!(
        "$ {}\n[{how}]\n{}",
        cut(command, RESULT),
        tail(&said, RESULT)
    )
}

/// What a call did that ran no command: the files it changed, or what it asked for outside this
/// machine's files.
fn other(step: &Step<'_>) -> Option<String> {
    let touched = step.touched.iter().map(|t| t.path.as_str());
    let paths: Vec<&str> = touched.filter(|path| !is_scratch(path)).collect();
    if !paths.is_empty() {
        let paths = cut(&paths.join(", "), RESULT);
        return Some(format!("[then it changed {paths}]"));
    }
    let is_seen = tools::find(step.name).is_some_and(|t| t.touch(step.input) != Touch::Read);
    let (what, how) = (cut(&step.input.to_string(), INPUT), in_words(step.how));
    (is_seen && step.touched.is_empty()).then(|| format!("[{} {what}: {how}]", step.name))
}

/// The files, and the commands with their results, between them the other things that were done.
#[must_use]
pub fn evidence(work: &Work<'_>) -> String {
    let mut done: Vec<String> = Vec::new();
    let mut commands = 0;
    // Older commands count too: a check that ran last turn still holds.
    for step in work.steps().iter().rev() {
        let Some(line) = step.command() else {
            done.extend(other(step));
            continue;
        };
        if commands == COMMANDS {
            break;
        }
        commands += 1;
        done.push(command(work, step, line));
    }
    done.reverse();
    if commands == 0 {
        done.push("(no command was run)".to_owned());
    }
    format!(
        "The files it changed, which is certain:\n\n{}\n\nThe commands, oldest first:\n\n{}",
        files_changed(work),
        done.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::super::testkit::Log;
    use super::*;
    use crate::native::facts;
    use crate::session::block::Block;
    use crate::session::event::Body;
    use crate::session::ids::PileId;

    #[test]
    fn a_command_beside_the_session_has_no_result_until_it_ends() {
        let mut log = Log::new();
        let pile = PileId("3".into());
        let call = log.asked("shell", json!({"run": "pip install x"}));
        log.push(Body::Ran {
            call,
            how: RunEnd::Ok,
            shown: vec![Block::Output {
                pile: pile.clone(),
                from: 0,
                len: 0,
                exit: None,
            }],
            full: None,
            touched: vec![],
        });
        let runs = evidence(&log.work());
        assert!(runs.contains("$ pip install x\n[still running"), "{runs}");
        log.push(Body::Told {
            key: facts::job(&pile),
            value: json!(true),
            text: "#3 ended with exit 1: no such package".into(),
            quoted: None,
        });
        let ended = evidence(&log.work());
        assert!(
            ended.contains("until it ended]\n#3 ended with exit 1"),
            "{ended}"
        );
        assert!(!ended.contains("succeeded"), "{ended}");
    }

    #[test]
    fn pages_and_questions_are_named_and_reading_is_not() {
        let mut log = Log::new();
        for (name, input) in [
            ("web", json!({"fetch": "https://example.com/guide"})),
            ("ask", json!({"question": "Linear or log?"})),
            ("look", json!({"ops": [{"read": {"path": "a"}}]})),
        ] {
            let call = log.asked(name, input);
            log.ran(&call, RunEnd::Ok, "", vec![]);
        }
        let said = evidence(&log.work());
        assert!(
            said.contains("[web {\"fetch\":\"https://example.com/guide\"}: succeeded]"),
            "{said}"
        );
        assert!(
            said.contains("[ask {\"question\":\"Linear or log?\"}: succeeded]"),
            "{said}"
        );
        assert!(!said.contains("[look"), "{said}");
    }
}
