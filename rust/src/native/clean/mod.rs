//! Whether a change is clean: only what was asked for, said once, in code and in words that a
//! person would stand behind. It is told from the texts alone, before and after, so it costs no
//! model and no command. What cannot be shown from them is not claimed: each rule here fired on at
//! most one in fifty commits that people made before models wrote code (`rust/bench/clean.py`).

use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;

pub use self::sizes::Limits;
use self::source::Line;
use self::tree::Gone;
use super::files::differs;

mod comments;
mod files;
mod proofs;
mod shape;
mod sizes;
pub mod source;
pub mod tree;
mod values;
pub mod words;

/// One file of a change.
#[derive(Debug, Clone)]
pub struct Change {
    pub path: String,
    /// `None` for a file that was not there.
    pub before: Option<String>,
    /// Empty for a file that is no text, as `before` is.
    pub after: String,
    /// How large it was and is.
    pub bytes: (usize, usize),
}

impl Change {
    #[must_use]
    pub fn of_text(path: String, before: Option<String>, after: String) -> Self {
        let bytes = (before.as_deref().map_or(0, str::len), after.len());
        Self {
            path,
            before,
            after,
            bytes,
        }
    }
}

/// What stands against a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub rule: &'static str,
    /// The kind of it, in a word that a list can count.
    pub kind: &'static str,
    pub path: String,
    pub line: usize,
    /// What it is and what to do about it.
    pub what: String,
    /// There may be a reason for it that no text shows: then it stands once it was told.
    pub may_stay: bool,
}

impl Found {
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}:{} {} ({})", self.path, self.line, self.what, self.rule)
    }
}

/// How often each of some names stands in the whole tree as it is after the change.
pub type Uses<'a> = &'a dyn Fn(&BTreeSet<&str>) -> BTreeMap<String, usize>;

/// What a change is judged by.
pub struct By<'a> {
    /// What it was made to do, in the words of whoever asked for it.
    pub asked: &'a str,
    pub limits: &'a Limits,
    pub uses: Uses<'a>,
}

/// A changed file, read.
struct File<'a> {
    path: &'a str,
    text: Vec<&'a str>,
    /// As they are now, the first at 0; none for a language that is not read.
    lines: Vec<Line>,
    was: Vec<Line>,
    /// Numbers of the lines that are new, the first at 1.
    new: BTreeSet<usize>,
    bytes: (usize, usize),
    is_created: bool,
    is_test: bool,
}

/// The changed files. A line that went from one place to another is not new.
fn files_of(changes: &[Change]) -> Vec<File<'_>> {
    let all: Vec<_> = changes
        .iter()
        .map(|c| differs(c.before.as_deref().unwrap_or_default(), &c.after))
        .collect();
    let gone = all.iter().flatten().filter(|c| !c.is_new);
    let mut gone = Gone::of(gone.map(|c| c.text));
    let files = changes.iter().zip(all).flat_map(|(change, differ)| {
        let new = differ.into_iter().filter(|c| c.is_new);
        let new = new
            .filter(|c| !gone.takes(c.text))
            .map(|c| c.line)
            .collect();
        let file = File {
            path: &change.path,
            text: change.after.lines().collect(),
            lines: source::read(&change.path, &change.after),
            was: source::read(&change.path, change.before.as_deref().unwrap_or_default()),
            new,
            bytes: change.bytes,
            is_created: change.before.is_none(),
            is_test: is_test(&change.path),
        };
        file.parts()
    });
    files.collect()
}

impl File<'_> {
    /// A Rust file of the product often ends in its tests: those are a part of their own.
    fn parts(mut self) -> Vec<Self> {
        let tests = source::tests_from(self.path, &self.lines).filter(|_| !self.is_test);
        let Some(at) = tests else { return vec![self] };
        let tests = Self {
            path: self.path,
            text: self.text.clone(),
            lines: self.lines.clone(),
            was: vec![],
            new: self.new.split_off(&at),
            bytes: (0, 0),
            is_created: self.is_created,
            is_test: true,
        };
        self.lines.truncate(at - 1);
        vec![self, tests]
    }

    /// The new lines of code and comments, with their numbers.
    fn added(&self) -> impl Iterator<Item = (usize, &Line)> {
        let all = self.lines.iter().zip(1..).map(|(line, n)| (n, line));
        all.filter(|(n, _)| self.new.contains(n))
    }

    /// The new lines as they stand in the file.
    fn written(&self) -> impl Iterator<Item = (usize, &str)> {
        let lines = self.new.iter();
        lines.filter_map(|n| Some((*n, *self.text.get(n - 1)?)))
    }
}

/// A kind of breach, and the rule that it is one of.
struct Sort {
    rule: &'static str,
    kind: &'static str,
    may_stay: bool,
}

impl Sort {
    const fn firm(rule: &'static str, kind: &'static str) -> Self {
        Self {
            rule,
            kind,
            may_stay: false,
        }
    }

    const fn doubtful(rule: &'static str, kind: &'static str) -> Self {
        Self {
            rule,
            kind,
            may_stay: true,
        }
    }

    fn at(&self, path: &str, line: usize, what: impl Into<String>) -> Found {
        Found {
            rule: self.rule,
            kind: self.kind,
            path: path.to_owned(),
            line,
            what: what.into(),
            may_stay: self.may_stay,
        }
    }

    /// One for each new line that `is` one.
    fn each<'a>(
        &self,
        files: impl Iterator<Item = &'a File<'a>>,
        is: impl Fn(&File<'_>, usize, &Line) -> bool,
        say: impl Fn(&Line) -> String,
    ) -> Vec<Found> {
        let mut found = vec![];
        for file in files {
            let lines = file.added().filter(|(n, line)| is(file, *n, line));
            found.extend(lines.map(|(n, line)| self.at(file.path, n, say(line))));
        }
        found
    }
}

/// Everything that a rule may look at.
struct Case<'a> {
    files: Vec<File<'a>>,
    /// The request, small.
    asked: String,
    limits: &'a Limits,
    uses: Uses<'a>,
}

impl Case<'_> {
    /// Those of some names that the request does not hold and that stand in the whole tree once,
    /// where they are given. One that the count does not have is not known to be alone.
    fn alone<'n>(&self, names: impl Iterator<Item = &'n str>) -> BTreeSet<&'n str> {
        let mut names: BTreeSet<&str> = names.filter(|name| !self.is_asked_for(name)).collect();
        if !names.is_empty() {
            let uses = (self.uses)(&names);
            names.retain(|name| uses.get(*name) == Some(&1));
        }
        names
    }

    fn is_asked_for(&self, name: &str) -> bool {
        self.asked.contains(&name.to_lowercase())
    }
}

/// The files of the product, without its tests.
fn product<'a, 'c>(case: &'c Case<'a>) -> impl Iterator<Item = &'c File<'a>> {
    case.files.iter().filter(|file| !file.is_test)
}

type Rule = fn(&Case<'_>) -> Vec<Found>;

const RULES: [Rule; 17] = [
    comments::of_the_change,
    comments::placeholders,
    comments::again,
    comments::too_many,
    values::places,
    values::twice,
    values::knobs,
    shape::swallowed,
    shape::silenced,
    shape::left_in,
    shape::unused,
    shape::copied,
    proofs::same_but_for_values,
    files::unasked,
    files::never,
    sizes::outgrown,
    words::of_a_change,
];

/// What stands against `changes`. Blocking: it may read the tree.
#[must_use]
pub fn judge(changes: &[Change], by: &By<'_>) -> Vec<Found> {
    let case = Case {
        files: files_of(changes),
        asked: by.asked.to_lowercase(),
        limits: by.limits,
        uses: by.uses,
    };
    let mut found: Vec<Found> = RULES.iter().flat_map(|rule| rule(&case)).collect();
    found.sort_by(|a, b| (&a.path, a.line, a.rule).cmp(&(&b.path, b.line, b.rule)));
    found
}

/// Whether a file holds tests, or what they need.
#[must_use]
pub fn is_test(path: &str) -> bool {
    const FOLDERS: [&str; 10] = [
        "/tests/",
        "/test/",
        "/testdata/",
        "/__tests__/",
        "/spec/",
        "/_test/",
        "/fixtures/",
        "/testkit/",
        "/benches/",
        "/examples/",
    ];
    const NAMES: [&str; 6] = [
        "_test.",
        "_tests.",
        ".test.",
        ".spec.",
        "testkit.",
        "conftest.",
    ];
    let path = format!("/{}", path.to_lowercase());
    let name = path.rsplit('/').next().unwrap_or_default();
    FOLDERS.iter().any(|folder| path.contains(folder))
        || NAMES.iter().any(|part| name.contains(part))
        || name.starts_with("test_")
        || name.starts_with("tests.")
        || name.starts_with("test.")
}

/// Whether a file is a text for people.
#[must_use]
pub fn is_prose(path: &str) -> bool {
    let end = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'));
    end.is_some_and(|(_, end)| ["md", "txt", "rst", "adoc"].contains(&end.to_lowercase().as_str()))
}

fn pattern(text: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "written in this folder, and each is run by a test"
    )]
    Regex::new(text).expect("a pattern")
}

/// Written by a program, or somebody else's.
fn is_made(path: &str) -> bool {
    const PARTS: [&str; 10] = [
        ".generated.",
        "_generated.",
        "_pb2.",
        ".pb.",
        "/generated/",
        "/vendor/",
        "/node_modules/",
        "/dist/",
        ".min.",
        "/third_party/",
    ];
    let path = format!("/{path}");
    PARTS.iter().any(|part| path.contains(part))
}

fn cut(text: &str) -> String {
    const SHOWN: usize = 80;
    let text = text.trim();
    let mut short: String = text.chars().take(SHOWN).collect();
    if short.len() < text.len() {
        short.push_str(" ..");
    }
    short
}

#[cfg(test)]
mod tests;
