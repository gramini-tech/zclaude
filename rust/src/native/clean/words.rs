//! Texts for people, read for the marks of one that nobody wrote: documents, comments and commit
//! messages. One mark that no person makes is enough; of those that people make too, several.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::{Case, Found, is_made, is_prose, pattern};

/// How a mark counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Weight {
    /// One is enough.
    Alone,
    /// People write it now and then: it counts together with others.
    Together,
}

struct Mark {
    rule: &'static str,
    name: &'static str,
    weight: Weight,
    is: LazyLock<Regex>,
}

macro_rules! mark {
    ($rule:literal, $weight:ident, $name:literal, $is:expr) => {
        Mark {
            rule: $rule,
            name: $name,
            weight: Weight::$weight,
            is: LazyLock::new(|| pattern($is)),
        }
    };
}

static MARKS: [Mark; 14] = [
    mark!("09.1", Alone, "an em dash", r"\u{2014}| \u{2013} "),
    mark!(
        "09.24",
        Alone,
        "words of a chat",
        r"(?i)\b(?:i hope this helps|certainly!|great question|you're absolutely right|let me know if you|as an ai\b|feel free to (?:reach|ask)|here's (?:a|the|what) (?:breakdown|summary|updated))"
    ),
    mark!(
        "09.4",
        Alone,
        "a run-up",
        r"(?i)\b(?:it'?s (?:worth|important to) not(?:ing|e)|it is (?:worth noting|important to (?:note|understand))|in essence|at its core|in conclusion|to put it simply|the honest answer is|in today's (?:fast|world|digital)|when it comes to|(?:this|the following) section (?:explains|describes|covers|provides))\b"
    ),
    mark!(
        "09.4",
        Together,
        "a filler between sentences",
        r"(?i)(?:^|[.:!?] +)(?:moreover|furthermore|additionally|notably|importantly|overall|ultimately|consequently|to be clear|fundamentally),|\bthat said[,.]"
    ),
    mark!(
        "09.5",
        Together,
        "a word of praise or fog",
        r"(?i)\b(?:delv(?:e|es|ing)|crucial(?:ly)?|robust(?:ly)?|seamless(?:ly)?|leverag(?:e|es|ed|ing)|landscape|realm|testament|tapestry|underscor(?:e|es|ing)|pivotal|myriad|meticulous(?:ly)?|nuanced|holistic(?:ally)?|elevat(?:e|es|ing)|unlock(?:s|ing) (?:the|new|a)|foster(?:s|ing)?|resonat(?:e|es)|genuinely|honestly|actually|really|deliberately|virtually|comprehensive(?:ly)?|streamlin(?:e|ed|es|ing)|empower(?:s|ing)?|cutting-edge|game-?changer|best-in-class|battle-tested|production-ready|enterprise-grade|blazing(?:ly)? fast|plays an? (?:vital|key|crucial|pivotal) role)\b"
    ),
    mark!(
        "09.2",
        Together,
        "a contrast for effect",
        r"(?i)\bnot (?:just|only|merely|simply)\b[^.;]{0,80}\b(?:but|it's|it is)\b|\b(?:isn't|is not|aren't) (?:just |only |merely |about )[^.;]{0,60}[;,.\u{2013}-] ?(?:it's|it is|they're|but)\b|, not (?:just |merely )?\w+[.;]"
    ),
    mark!(
        "09.25",
        Together,
        "a tail that comments on its own sentence",
        r"(?i), (?:thereby |thus |effectively )?(?:ensuring|highlighting|underscoring|emphasi[sz]ing|reflecting|showcasing|enabling|allowing|making (?:it|them)|providing|facilitating|fostering|demonstrating) "
    ),
    mark!(
        "09.25",
        Together,
        "\"serves as\" for \"is\"",
        r"(?i)\b(?:serves as|stands as|acts as|functions as|boasts|represents a (?:significant|major|key))\b"
    ),
    mark!(
        "09.8",
        Together,
        "a list whose items begin in bold",
        r"^\s*(?:[-*]|\d+\.) \*\*[^*]{2,60}(?::\*\*|\*\*(?::| [\u{2013}-]))"
    ),
    mark!(
        "09.24",
        Together,
        "an emoji",
        r"[\u{1F300}-\u{1FAFF}\u{2705}\u{2728}\u{274C}\u{26A0}\u{1F680}]"
    ),
    mark!(
        "09.25",
        Together,
        "\"simply\" and its like",
        r"(?i)\b(?:simply|easily|effortless(?:ly)?|obviously|just works)\b"
    ),
    mark!("09.25", Together, "curly quotes", r"[\u{201C}\u{201D}]"),
    mark!(
        "09.22",
        Together,
        "a telling of the change",
        r"(?i)\b(?:has been (?:updated|refactored|enhanced|improved|renamed|replaced)|was previously|no longer (?:uses|needs|requires)|now (?:uses|supports|returns|includes|handles|correctly))\b"
    ),
    mark!(
        "09.25",
        Together,
        "a heading in title case",
        r"^#{1,6} (?:[A-Z][a-z]+ ){2,}(?:(?:and|of|the|for|to|in|with) )?[A-Z][a-z]+\s*$"
    ),
];

/// As many marks of the weaker kind, and as many a hundred words, make a manner.
const MANY: usize = 4;
const DENSE: usize = 40;

/// The marks in some lines of a text: what stands alone, and of the others the whole when they are
/// many for its length.
fn marks(lines: &[(usize, &str)]) -> Vec<(&'static Mark, usize)> {
    let (mut alone, mut together) = (vec![], vec![]);
    for (n, line) in lines {
        for mark in &MARKS {
            if mark.is.is_match(line) {
                let list = if mark.weight == Weight::Alone {
                    &mut alone
                } else {
                    &mut together
                };
                list.push((mark, *n));
            }
        }
    }
    let words: usize = lines
        .iter()
        .map(|(_, line)| line.split_whitespace().count())
        .sum();
    let kinds: BTreeSet<&str> = together.iter().map(|(mark, _)| mark.name).collect();
    if together.len() >= MANY && kinds.len() > 1 && together.len() * DENSE >= words {
        alone.extend(together);
    }
    alone
}

/// The lines of a document that are its own words: without code and what is quoted.
fn told<'a>(lines: impl Iterator<Item = (usize, &'a str)>) -> Vec<(usize, String)> {
    let mut is_fenced = false;
    let own = lines.filter(|(_, line)| {
        let is_fence = line.trim_start().starts_with("```");
        is_fenced ^= is_fence;
        !is_fence && !is_fenced && !line.starts_with("    ") && !line.starts_with('>')
    });
    own.map(|(n, line)| (n, line.split('`').step_by(2).collect::<Vec<_>>().join("`")))
        .collect()
}

fn found(path: &str, lines: &[(usize, String)], what_it_is: &str) -> Vec<Found> {
    let lines: Vec<(usize, &str)> = lines.iter().map(|(n, line)| (*n, line.as_str())).collect();
    let mut all: Vec<Found> = vec![];
    for (mark, line) in marks(&lines) {
        if !all.iter().any(|f| f.what.starts_with(mark.name)) {
            all.push(Found {
                rule: mark.rule,
                kind: mark.name,
                path: path.to_owned(),
                line,
                what: format!("{} in {what_it_is}: say it as a person would", mark.name),
                may_stay: mark.weight == Weight::Together,
            });
        }
    }
    all
}

/// What a change adds to its documents, or says in its comments.
pub(super) fn of_a_change(case: &Case<'_>) -> Vec<Found> {
    let files = case.files.iter().filter(|file| !is_made(file.path));
    let all = files.flat_map(|file| {
        if is_prose(file.path) {
            return found(file.path, &told(file.written()), "this text");
        }
        let said = file
            .added()
            .filter(|(_, line)| !line.said.trim().is_empty());
        let said: Vec<_> = said.map(|(n, line)| (n, line.said.clone())).collect();
        found(file.path, &said, "a comment")
    });
    all.collect()
}

/// The marks that are told at the first one, right after an edit; a contrast from the third on.
const AT_ONCE: [&str; 4] = ["09.1", "09.2", "09.4", "09.5"];
const CONTRASTS: usize = 3;

/// The first of those rules that new lines of a document break, what it is called, and where.
#[must_use]
pub fn at_once<'a>(
    lines: impl Iterator<Item = (usize, &'a str)>,
) -> Option<(&'static str, &'static str, Vec<usize>)> {
    let lines = told(lines);
    AT_ONCE.iter().find_map(|rule| {
        let marks = MARKS.iter().filter(|mark| mark.rule == *rule);
        let mut names = marks.clone().map(|mark| mark.name);
        let has = |line: &str| marks.clone().any(|mark| mark.is.is_match(line));
        let at: Vec<usize> = lines
            .iter()
            .filter(|(_, line)| has(line))
            .map(|(n, _)| *n)
            .collect();
        let many = if *rule == "09.2" { CONTRASTS } else { 1 };
        (at.len() >= many).then_some((*rule, names.next()?, at))
    })
}

/// What a commit's message has against it.
#[must_use]
pub fn of_a_message(message: &str) -> Vec<Found> {
    let lines = message.lines().zip(1..).map(|(line, n)| (n, line));
    found("the commit message", &told(lines), "it")
}
