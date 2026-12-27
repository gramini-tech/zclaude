//! 02.22, 02.23, 02.35, 02.1: an error that is dropped in silence, a warning that is switched off
//! without a word, what a search for a fault left behind, a name that nobody uses, and code that
//! stands there twice.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use super::source::{Line, is_rust, names};
use super::{Case, File, Found, Sort, cut, is_made, pattern, product};
use regex::Regex;

const DROPPED: Sort = Sort::firm("02.22", "error dropped");
const OFF: Sort = Sort::firm("02.22", "check off");
const LEFT_BEHIND: Sort = Sort::firm("02.10", "left behind");
const UNUSED: Sort = Sort::doubtful("02.35", "unused");
const COPIED: Sort = Sort::doubtful("02.1", "copied");

/// Catches everything and does nothing, on one line or with the next.
static CATCHES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?:^\s*except(?:\s+(?:Base)?Exception)?(?:\s+as\s+\w+)?\s*:|\bcatch\s*(?:\([^)]*\))?\s*\{)\s*(.*)$",
    )
});
/// What stands there when nothing is done.
const NOTHING: [&str; 5] = ["pass", "...", "}", "{}", "};"];
static QUIET: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\.catch\(\s*(?:\(\w*\)|\w+)\s*=>\s*\{\s*\}\s*\)"));

fn drops(file: &File<'_>, n: usize, line: &Line) -> bool {
    if !line.said.trim().is_empty() {
        return false;
    }
    if QUIET.is_match(&line.code) {
        return true;
    }
    let Some(caught) = CATCHES.captures(&line.code) else {
        return false;
    };
    let same_line = caught.get(1).map_or("", |rest| rest.as_str().trim());
    if !same_line.is_empty() {
        return NOTHING.contains(&same_line);
    }
    let next = file.lines.get(n);
    next.is_some_and(|l| l.said.trim().is_empty() && NOTHING.contains(&l.code.trim()))
}

pub fn swallowed(case: &Case<'_>) -> Vec<Found> {
    DROPPED.each(product(case), drops, |_| {
        "every error is dropped here without a word: catch the one you expect, or say in a comment why nothing is to be done".to_owned()
    })
}

/// Switches a warning off, up to where a reason may stand.
static SWITCH: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?:type:\s*ignore(?:\[[\w\-, ]*\])?|noqa(?::\s*[A-Z]+\d+(?:[, ]+[A-Z]+\d+)*)?|pylint:\s*disable=[\w\-,]+|eslint-disable(?:-next-line|-line)?(?:\s+[\w@/\-]+(?:,\s*[\w@/\-]+)*)?|@ts-(?:ignore|expect-error|nocheck)|nolint(?::[\w,]+)?)(.*)$",
    )
});

/// Whether a line switches a check off and gives no reason.
fn is_bare(line: &Line) -> bool {
    let reason = SWITCH.captures(&line.said).and_then(|c| c.get(1));
    reason.is_some_and(|r| r.as_str().chars().filter(|c| c.is_alphabetic()).count() < 4)
}

pub fn silenced(case: &Case<'_>) -> Vec<Found> {
    // Where the project does it so, it is its custom.
    let files = product(case).filter(|file| !file.was.iter().any(is_bare));
    let is_off = |file: &File<'_>, n: usize, line: &Line| {
        let above = file.lines.get(n.wrapping_sub(2));
        is_bare(line) && !above.is_some_and(Line::is_only_said)
    };
    OFF.each(files, is_off, |line| {
        format!(
            "`{}` switches a check off without its reason: cure what it warns of, or say why it is wrong here",
            cut(&line.said)
        )
    })
}

static LEFT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^\s*(?:debugger;?$|breakpoint\(\)|(?:import )?i?pdb(?:$|\.set_trace\(\))|dbg!\(|binding\.pry$|todo!\(|unimplemented!\()|=\s*dbg!\(",
    )
});

pub fn left_in(case: &Case<'_>) -> Vec<Found> {
    LEFT_BEHIND.each(
        product(case),
        |_, _, line| LEFT.is_match(&line.code),
        |line| {
            format!(
                "`{}` was left behind by the work: take it out",
                cut(&line.code)
            )
        },
    )
}

/// Gives a name to a function, a class or a value at the top of a file.
static NAMES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(?:async )?(?:def|class) (\w+)|^(?:function\*?|async function|class|const|let|var) (\w+)\b|^func (?:\([^)]*\) )?([a-z]\w*)\(|^([A-Z][A-Z0-9_]{2,}) *(?::[^=]*)?= ",
    )
});
/// Called by a program that finds them by their name.
const FOUND: [&str; 6] = ["main", "init", "setup", "teardown", "handler", "default"];

fn named<'a>(file: &'a File<'_>) -> impl Iterator<Item = (usize, &'a str)> {
    let given = file.added().filter_map(|(n, line)| {
        let found = NAMES.captures(&line.code)?;
        let name = found.iter().skip(1).flatten().next()?.as_str();
        let above = file
            .lines
            .get(n.wrapping_sub(2))
            .map_or("", |l| l.code.trim_start());
        let is_found = FOUND.contains(&name) || name.starts_with("__") || above.starts_with('@');
        (!is_found).then_some((n, name))
    });
    given.filter(|(_, name)| {
        !file
            .was
            .iter()
            .any(|line| names(&line.code).any(|w| w == *name))
    })
}

/// A name that this change brings and that stands nowhere but where it is given. Rust's own
/// compiler tells of them.
pub fn unused(case: &Case<'_>) -> Vec<Found> {
    let files = product(case).filter(|f| !is_made(f.path) && !is_rust(f.path));
    let given: Vec<(&File<'_>, usize, &str)> = files
        .flat_map(|file| named(file).map(move |(n, name)| (file, n, name)))
        .collect();
    let alone = case.alone(given.iter().map(|(_, _, name)| *name));
    let given = given
        .into_iter()
        .filter(|(_, _, name)| alone.contains(name));
    given
        .map(|(file, n, name)| {
            let what = format!(
                "`{name}` is new, nothing uses it and the request does not name it: use it or take it out"
            );
            UNUSED.at(file.path, n, what)
        })
        .collect()
}

/// So many lines of code that say something, one after the other, are no coincidence.
const BLOCK: usize = 8;

/// The lines of a file that carry something, each with its number and without its indent.
fn weighty<'a>(file: &'a File<'_>) -> Vec<(usize, &'a Line)> {
    let all = file.lines.iter().zip(1..).map(|(line, n)| (n, line));
    let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
    all.filter(|(_, line)| letters(&line.code) > 3 || !line.values.is_empty())
        .collect()
}

fn block_of(lines: &[(usize, &Line)]) -> String {
    let mut text = String::new();
    for (_, line) in lines {
        text.push_str(line.code.trim());
        text.push('\n');
        line.values.iter().for_each(|value| text.push_str(value));
    }
    text
}

/// Where a block of code stands: in which file, from which line, and whether all of it is new.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    file: usize,
    line: usize,
    is_new: bool,
}

/// Every block of the files with its places.
fn blocks(files: &[&File<'_>]) -> BTreeMap<String, Vec<Place>> {
    let mut seen: BTreeMap<String, Vec<Place>> = BTreeMap::new();
    for (at, file) in files.iter().enumerate() {
        for block in weighty(file).windows(BLOCK) {
            let place = Place {
                file: at,
                line: block.first().map_or(0, |(n, _)| *n),
                is_new: block.iter().all(|(n, _)| file.new.contains(n)),
            };
            seen.entry(block_of(block)).or_default().push(place);
        }
    }
    seen
}

/// The last new one of some places that hold the same, and another of them.
fn pair(places: &[Place]) -> Option<(Place, Place)> {
    let new = *places.iter().rev().find(|place| place.is_new)?;
    let other = *places.iter().find(|place| **place != new)?;
    Some((new, other))
}

/// New code that stands in the changed files a second time; the first block of each file.
pub fn copied(case: &Case<'_>) -> Vec<Found> {
    let files: Vec<&File<'_>> = product(case).filter(|f| !is_made(f.path)).collect();
    let mut first: BTreeMap<usize, (Place, Place)> = BTreeMap::new();
    for (new, other) in blocks(&files).values().filter_map(|places| pair(places)) {
        let known = first.entry(new.file).or_insert((new, other));
        if new.line < known.0.line {
            *known = (new, other);
        }
    }
    let told = first.into_values().filter_map(|(new, other)| {
        let (file, there) = (files.get(new.file)?, files.get(other.file)?);
        let what = format!(
            "{BLOCK} lines and more from here stand at {}:{} too: say them once",
            there.path, other.line
        );
        Some(COPIED.at(file.path, new.line, what))
    });
    told.collect()
}
