//! A rule of the project whose breach code can see. Its file has a `sign`: the text that a
//! command, or a line that is written, holds when it goes against the rule. The house writes one
//! once the rule was broken although it was told; `refuse: yes` beside it, which only the person
//! writes, makes a gate of it.
//!
//! Such a rule from failures is left untold in one window of four. When ten of those pass and
//! nothing is broken, the house has its text told no more, and the sign goes on being looked for.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use super::rules::When;
use super::{Step, Wants, Work, fired, is_prose, squeezed};
use crate::native::boot::taught::{Entry, Taught};
use crate::native::gate::act::{Act, Kind};
use crate::native::gate::mark;
use crate::session::event::Body;

/// Before the name of a rule that this window is not told.
pub const UNTOLD: &str = "untold.";
/// The value of a rule's fact when its subject came up and it was not told.
pub const LEFT_OUT: &str = "left out";
/// A shorter text stands in too much that breaks nothing.
pub const SHORTEST: usize = 4;
/// One window in so many goes without a rule that is put to the test.
const ONE_IN: u64 = 4;

/// One rule that can be seen to be broken.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Signed {
    place: String,
    line: String,
    sign: String,
    when: Option<When>,
    refuses: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signs(Vec<Signed>);

impl Signs {
    /// Of all the project's rules, those that are told no more among them.
    #[must_use]
    pub fn of(taught: &Taught) -> Self {
        let all = taught.rules.iter().chain(&taught.silent);
        Self(
            all.filter_map(|rule| {
                Some(Signed {
                    place: rule.place(),
                    line: rule.line(),
                    sign: rule.sign.clone()?,
                    when: rule.when.as_deref().and_then(When::of_a_note),
                    refuses: rule.refuses,
                })
            })
            .collect(),
        )
    }

    /// The rules that a call which has just run went against: the line for its result, and the
    /// record that `cdeck rules` and the house count.
    #[must_use]
    pub fn after(&self, work: &Work<'_>, now: &Step<'_>, root: &Path) -> Vec<(String, Body)> {
        let mut out = Vec::new();
        if self.0.is_empty() {
            return out;
        }
        let mut say = |rule: &Signed, wants: Wants, at: String| {
            let line = format!("{} was not followed: {}", rule.place, rule.line);
            out.push((line, fired(&rule.place, wants, &[at], "")));
        };
        if let Some(command) = now.command() {
            for rule in self.0.iter().filter(|r| holds(command, &r.sign)) {
                say(rule, Wants::Leave, squeezed(command));
            }
        }
        for change in work.changes(now) {
            for rule in &self.0 {
                if rule.is_about(&work.cwd.join(&change.path), root)
                    && change.added.iter().any(|(_, l)| holds(l, &rule.sign))
                {
                    say(rule, Wants::Change, change.path.clone());
                }
            }
        }
        out
    }

    /// The rule that refuses an act before it happens: where it is, and what it says.
    #[must_use]
    pub fn refuses(&self, act: &Act, root: &Path) -> Option<(&str, &str)> {
        let field = |name: &str| act.input.get(name).and_then(Value::as_str);
        let breaks = |rule: &&Signed| match &act.kind {
            Kind::Run { command, .. } => holds(command, &rule.sign),
            Kind::Write(path) => {
                let was = field("old_string").is_some_and(|old| holds(old, &rule.sign));
                let new = field("new_string").or_else(|| field("content"));
                !was && rule.is_about(path, root) && new.is_some_and(|new| holds(new, &rule.sign))
            }
            Kind::Read(_) | Kind::Reach(_) | Kind::Other => false,
        };
        let rule = self.0.iter().filter(|r| r.refuses).find(breaks)?;
        Some((&rule.place, &rule.line))
    }
}

impl Signed {
    /// A document may say what not to do; a rule about some files is about those alone.
    fn is_about(&self, path: &Path, root: &Path) -> bool {
        let names = |when: &When| when.globs.is_empty() || when.names(path, root);
        !is_prose(&path.to_string_lossy()) && self.when.as_ref().is_none_or(names)
    }
}

/// Whether a text holds a sign as words of its own: `pnpm install` does not hold `npm install`.
#[must_use]
pub fn holds(text: &str, sign: &str) -> bool {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(sign).any(|(at, _)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(at + sign.len()..).and_then(|t| t.chars().next());
        !(is_word(before) && is_word(sign.chars().next())
            || is_word(after) && is_word(sign.chars().next_back()))
    })
}

/// The rules that a window goes without, by their places. The same window of the same session
/// always goes without the same ones.
#[must_use]
pub fn left_out(taught: &Taught, session: &str, upto: u64) -> BTreeSet<String> {
    let is_tried = |rule: &&Entry| rule.sign.is_some() && rule.is_of_failures && !rule.refuses;
    let places = taught.rules.iter().filter(is_tried).map(Entry::place);
    places
        .filter(|place| {
            let name = mark([session.as_bytes(), &upto.to_le_bytes(), place.as_bytes()]);
            let number = name.get(..8).and_then(|n| u64::from_str_radix(n, 16).ok());
            number.is_some_and(|n| n % ONE_IN == 0)
        })
        .collect()
}

/// The records of them for the log, right after the window has opened.
pub fn untold(places: &BTreeSet<String>) -> impl Iterator<Item = Body> {
    places.iter().map(|place| Body::Told {
        key: format!("{UNTOLD}{place}"),
        value: json!(true),
        text: String::new(),
        quoted: None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::testkit::Log;
    use super::*;
    use crate::native::boot::testkit::scratch;
    use crate::session::event::{Call, RunEnd};

    fn rules(files: &[(&str, &str)]) -> Taught {
        let at = scratch("");
        for (name, text) in files {
            at.work(&format!(".cdeck/rules/{name}.md"), text);
        }
        Taught::read(&at.places.own())
    }

    const PNPM: &str =
        "---\ndescription: Install with pnpm.\nsign: npm install\nfrom: failures\n---\n";
    const CLOCK: &str = "---\ndescription: Take the time from the clock module.\nwhen: src/**/*.rs\nsign: SystemTime::now()\nfrom: you\nrefuse: yes\n---\n";

    #[test]
    fn a_sign_is_seen_in_a_command_and_in_new_lines_and_as_words_alone() {
        let signs = Signs::of(&rules(&[("pnpm", PNPM), ("clock", CLOCK)]));
        let mut log = Log::new();
        log.shell("cd web && npm install left-pad", 0, "");
        log.shell("pnpm install left-pad", 0, "");
        let bad = "let t = SystemTime::now();\n";
        log.edit("src/a/time.rs", None, bad);
        log.edit("src/a/time.rs", Some(bad), &format!("// a\n{bad}"));
        log.edit("tools/time.rs", None, bad);
        log.edit("src/why.md", None, bad);
        let work = log.work();
        let said: Vec<Vec<String>> = work
            .steps()
            .iter()
            .map(|s| {
                signs
                    .after(&work, s, &log.cwd)
                    .into_iter()
                    .map(|(l, _)| l)
                    .collect()
            })
            .collect();
        let counts: Vec<usize> = said.iter().map(Vec::len).collect();
        assert_eq!(counts, [1, 0, 1, 0, 0, 0], "{said:?}");
        let first = said.concat().remove(0);
        assert!(
            first.contains(".cdeck/rules/pnpm.md") && first.contains("Install with pnpm."),
            "{first}"
        );
    }

    #[test]
    fn only_a_rule_that_the_person_made_a_gate_refuses() {
        let signs = Signs::of(&rules(&[("pnpm", PNPM), ("clock", CLOCK)]));
        let write = |path: &str, input: Value| Act {
            tool: "Edit".to_owned(),
            input,
            kind: Kind::Write(path.into()),
            part: 0,
        };
        let bad = "SystemTime::now()";
        let root = Path::new("/w");
        let new = write(
            "/w/src/a.rs",
            json!({ "old_string": "x", "new_string": bad }),
        );
        let refused = signs.refuses(&new, root).unwrap();
        assert_eq!(refused.0, ".cdeck/rules/clock.md");
        let kept = json!({ "old_string": bad, "new_string": format!("{bad} ") });
        assert_eq!(signs.refuses(&write("/w/src/a.rs", kept), root), None);
        let run = Act {
            tool: "Bash".to_owned(),
            input: json!({ "command": "npm install" }),
            kind: Kind::Run {
                command: "npm install".to_owned(),
                outside: None,
            },
            part: 0,
        };
        assert_eq!(signs.refuses(&run, root), None, "it is said afterwards");
    }

    #[test]
    fn about_one_window_in_four_goes_without_a_rule_of_failures() {
        let yours = CLOCK.replace("refuse: yes\n", "");
        let gate = PNPM.replace("from:", "refuse: yes\nfrom:");
        let taught = rules(&[("pnpm", PNPM), ("clock", &yours), ("gate", &gate)]);
        let of = |n: u64| left_out(&taught, "s", n);
        let without = (0..400).filter(|n| !of(*n).is_empty()).count();
        assert!((60..140).contains(&without), "{without}");
        assert_eq!(of(7), of(7));
        let told = [".cdeck/rules/clock.md", ".cdeck/rules/gate.md"];
        assert!((0..400).all(|n| told.iter().all(|place| !of(n).contains(*place))));
    }

    #[test]
    fn a_rule_that_is_told_no_more_is_still_looked_for() {
        let quiet = PNPM.replace("from:", "silent: yes\nfrom:");
        let taught = rules(&[("pnpm", &quiet)]);
        assert_eq!((taught.rules.len(), taught.silent.len()), (0, 1));
        assert_eq!(taught.applied("", &BTreeSet::new()), "");
        let mut log = Log::new();
        log.shell("npm install", 0, "");
        let work = log.work();
        let call = Call {
            id: "c".into(),
            name: "shell".into(),
            input: json!({ "run": "npm install" }),
        };
        let step = Step {
            seq: 9,
            id: &call.id,
            name: &call.name,
            input: &call.input,
            how: &RunEnd::Ok,
            shown: &[],
            touched: &[],
        };
        assert_eq!(Signs::of(&taught).after(&work, &step, &log.cwd).len(), 1);
    }
}
