//! The programs that a session's commands asked for and that its machine does not have.

use std::collections::BTreeMap;

use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, RunEnd};

/// How a shell ends that did not find the program.
const NOT_FOUND: i32 = 127;

/// Each by its name, with when it was missed last.
#[derive(Debug, Default)]
pub struct Missed(BTreeMap<String, u64>);

impl Missed {
    pub fn take(&mut self, event: &Event) {
        if let Body::Ran {
            how: RunEnd::Failed {
                exit: Some(NOT_FOUND),
            },
            shown,
            ..
        } = &event.body
        {
            let programs = programs(shown).into_iter();
            self.0.extend(programs.map(|name| (name, event.at_ms)));
        }
    }

    /// Those that were missed at `from_ms` or later.
    pub fn since(&self, from_ms: u64) -> impl Iterator<Item = &str> {
        let late = self.0.iter().filter(move |(_, at)| **at >= from_ms);
        late.map(|(name, _)| name.as_str())
    }
}

/// `bash: line 1: ffprobe: command not found`, `sh: 1: ffprobe: not found`, and zsh's
/// `command not found: ffprobe`.
fn programs(shown: &[Block]) -> Vec<String> {
    let text = say_all(shown);
    let name = |line: &str| {
        let line = line.trim_end();
        let after = line.split_once("command not found: ").map(|(_, name)| name);
        let before = || {
            let ends = [": command not found", ": not found"];
            let missing = ends.iter().find_map(|end| line.strip_suffix(end));
            missing?.rsplit(": ").next()
        };
        after
            .or_else(before)
            .filter(|name| is_program(name))
            .map(str::to_owned)
    };
    text.lines().filter_map(name).collect()
}

/// A name that is looked up on the `PATH`, and no file or function of the project.
fn is_program(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
    !name.is_empty() && name.len() <= 40 && name.chars().all(fits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shell_names_the_program_in_its_own_way_and_a_file_is_none() {
        let shown = [Block::text(
            "bash: line 1: ffprobe: command not found\nsh: 1: jq: not found\nzsh: command not found: rg\n\
             bash: ./build.sh: command not found\nthe page was: not found at all",
        )];
        assert_eq!(programs(&shown), ["ffprobe", "jq", "rg"]);
        let ran = |exit| Event {
            seq: 1,
            at_ms: 50,
            ms: None,
            body: Body::Ran {
                call: "c".into(),
                how: RunEnd::Failed { exit: Some(exit) },
                shown: shown.to_vec(),
                full: None,
                touched: Vec::new(),
            },
        };
        let since = |exit, from_ms| {
            let mut missed = Missed::default();
            missed.take(&ran(exit));
            missed.since(from_ms).count()
        };
        assert_eq!((since(127, 50), since(127, 51), since(1, 0)), (3, 0, 0));
    }
}
