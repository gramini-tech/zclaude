//! What the session's calls did, for a model that judges it from outside.

use std::collections::BTreeSet;

use super::super::{Job, Step, Work, is_cache};
use super::cut;
use crate::session::event::RunEnd;

mod other;
use other::other;

const COMMANDS: usize = 40;
const RESULT: usize = 600;
const FILES: usize = 100;
/// So many of the calls that looked at files, the last ones.
const LOOKS: usize = 30;

/// The end of a command's output says how it went.
fn tail(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

/// The files that the session's calls changed, one a line: an edit is no command, and is known.
fn files_changed(work: &Work<'_>) -> String {
    let touched = work.steps().iter().flat_map(|s| s.touched);
    let paths = touched.map(|t| t.path.as_str());
    let paths: BTreeSet<&str> = paths.filter(|path| !is_cache(path)).collect();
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

/// The files, and the commands with their results, between them the other things that were done.
#[must_use]
pub fn evidence(work: &Work<'_>) -> String {
    let mut done: Vec<String> = Vec::new();
    let (mut commands, mut looks) = (0, 0);
    // Older commands count too: a check that ran last turn still holds.
    for step in work.steps().iter().rev() {
        looks += usize::from(step.name == "look");
        if step.name == "look" && looks > LOOKS {
            continue;
        }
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
    fn what_a_run_leaves_behind_is_no_file_that_was_changed() {
        let mut log = Log::new();
        log.edit("mean.py", Some("a"), "b");
        log.edit("__pycache__/mean.pyc", None, "x");
        let said = evidence(&log.work());
        assert!(said.contains("which is certain:\n\nmean.py\n\n"), "{said}");
    }

    #[test]
    fn pages_questions_and_searches_are_named() {
        let mut log = Log::new();
        for (name, input) in [
            ("web", json!({"fetch": "https://example.com/guide"})),
            ("ask", json!({"question": "Linear or log?"})),
            ("look", json!({"ops": [{"read": "a.py"}]})),
            ("look", json!({"ops": [{"find": "\\bf\\("}]})),
        ] {
            let call = log.asked(name, input);
            log.ran(&call, RunEnd::Ok, "a.py\n1:def f():", vec![]);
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
        let read = "[look {\"ops\":[{\"read\":\"a.py\"}]}: succeeded]\n\n";
        assert!(
            said.contains(read),
            "what a file holds is not repeated: {said}"
        );
        assert!(
            said.contains("\\\\(\"}]}: succeeded]\na.py\n1:def f():"),
            "{said}"
        );
    }
}
