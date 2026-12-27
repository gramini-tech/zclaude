//! 02.34: a comment gives a reason that the code cannot show. It does not say the code again, nor
//! what changed, nor what somebody has still to write.

use std::sync::LazyLock;

use regex::Regex;

use super::source::{Line, parts_of_names};
use super::{Case, File, Found, Sort, cut, pattern, product};

/// Speaks of the edit and its request, which a reader of the file never saw.
static CHANGE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^(?:(?:newly |now )?(?:added|updated|changed|fixed|refactored|renamed|moved|replaced|modified)\b(?: (?:to|from|by|for|this|the|in)\b|:)|new:|(?:as|per) (?:requested|the (?:request|requirements?|spec|issue|ticket|instructions?))\b|(?:this|the) (?:change|fix|edit|patch|refactor(?:ing)?) )|\b(?:the (?:old|previous) (?:implementation|version|behaviou?r|code|approach) (?:was|did|used|had)|as (?:requested|instructed) by the (?:user|owner|request)|(?:requirement|step|task|criterion) #?\d+ of the (?:request|task|issue))",
    )
});
/// Stands where work should be.
static LATER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:in (?:a )?(?:real|production|full|actual) (?:implementation|app(?:lication)?|system|world|code|environment)|placeholder (?:implementation|for now|until|value)|(?:simplified|dummy|naive|stub|mock) (?:implementation|version) (?:for now|that|which|of)|for now,? (?:just|we|this|it|return)|just for now|rest of (?:the )?(?:code|file|function|implementation|class)(?: (?:here|remains|unchanged|stays|as before))|existing code (?:here|remains|unchanged|stays)|(?:implement|handle|do|fix) (?:this|it) later|not (?:yet )?implemented yet|left as an exercise)\b",
    )
});

const TOLD: Sort = Sort::firm("02.34", "change told");
const MISSING: Sort = Sort::firm("02.10", "placeholder");
const AGAIN: Sort = Sort::doubtful("02.34", "code told again");
const MANY: Sort = Sort::doubtful("02.34", "comments");

pub fn of_the_change(case: &Case<'_>) -> Vec<Found> {
    TOLD.each(
        case.files.iter(),
        |file, n, line| CHANGE.is_match(line.said.trim()) && !is_of_a_version(file, n),
        |line| {
            format!(
                "`{}` tells of the change; a reader sees only what is there now: say why it is so, or take it out",
                cut(&line.said)
            )
        },
    )
}

/// Documentation tells since which version something is so.
fn is_of_a_version(file: &File<'_>, n: usize) -> bool {
    let above = file.lines.get(n.saturating_sub(3)..n).unwrap_or_default();
    above
        .iter()
        .any(|line| line.said.to_lowercase().contains("version"))
}

pub fn placeholders(case: &Case<'_>) -> Vec<Found> {
    MISSING.each(
        product(case),
        |_, _, line| LATER.is_match(&line.said),
        |line| {
            format!(
                "`{}` stands where work is missing: do it, or say in your answer that it is not done",
                cut(&line.said)
            )
        },
    )
}

/// Words that carry nothing in a comment about the next line.
const SMALL: [&str; 30] = [
    "a", "all", "an", "and", "are", "as", "at", "by", "each", "for", "from", "if", "in", "into",
    "is", "it", "its", "new", "of", "on", "or", "our", "that", "the", "then", "this", "to", "we",
    "with", "your",
];
/// As long as a comment may be that says no more than its line.
const SHORT: usize = 8;

fn stem(word: &str) -> &str {
    let ends = ["ing", "ies", "es", "ed", "s", "e", "y"];
    let mut stems = ends.iter().filter_map(|end| word.strip_suffix(end));
    stems.find(|stem| stem.len() > 2).unwrap_or(word)
}

/// Whether each word of a comment is in the code below it.
fn says_again(said: &str, code: &str) -> bool {
    let words = parts_of_names(said);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let mut told = words.iter().filter(|word| !SMALL.contains(word)).peekable();
    if words.len() > SHORT || told.clone().count() < 2 {
        return false;
    }
    let there = parts_of_names(code);
    told.all(|word| there.iter().any(|part| stem(part) == stem(word)))
}

/// What a language's own tools read, and often demand.
fn is_documentation(file: &File<'_>, n: usize) -> bool {
    let text = file.text.get(n - 1).map_or("", |line| line.trim_start());
    ["///", "//!", "/**", "\"\"\"", "'''"]
        .iter()
        .any(|start| text.starts_with(start))
}

/// Whether a comment of one line stands by itself above some code.
fn is_alone(file: &File<'_>, n: usize, line: &Line) -> bool {
    let above = file.lines.get(n.wrapping_sub(2));
    let below = file.lines.get(n);
    line.is_only_said()
        && above.is_none_or(|l| !l.is_only_said())
        && below.is_some_and(|l| !l.code.trim().is_empty())
        && !is_documentation(file, n)
}

pub fn again(case: &Case<'_>) -> Vec<Found> {
    let is_again = |file: &File<'_>, n: usize, line: &Line| {
        let code = file.lines.get(n).map_or("", |l| &l.code);
        is_alone(file, n, line) && says_again(&line.said, code)
    };
    AGAIN.each(product(case), is_again, |line| {
        format!(
            "`{}` says what the next line says: take it out",
            cut(&line.said)
        )
    })
}

/// From this many new lines on, a share means something.
const ENOUGH: usize = 40;

/// Lines that are said and lines in all, without empty ones.
fn share<'a>(lines: impl Iterator<Item = &'a Line>) -> (usize, usize) {
    lines.fold((0, 0), |(said, all), line| {
        let is_empty = line.code.trim().is_empty() && line.said.trim().is_empty();
        (
            said + usize::from(line.is_only_said()),
            all + usize::from(!is_empty),
        )
    })
}

/// New code that is told as long as it is, in a file that was not like that.
pub fn too_many(case: &Case<'_>) -> Vec<Found> {
    let all = product(case).filter_map(|file| {
        let (said, all) = share(file.added().map(|(_, line)| line));
        let (was, had) = share(file.was.iter());
        let is_much = all >= ENOUGH && said * 2 >= all;
        let was_so = had >= ENOUGH && was * 4 >= had;
        (is_much && !was_so).then(|| {
            let what = format!(
                "{said} of {all} new lines are comments: keep those that give a reason the code cannot show"
            );
            let first = file.new.first().copied().unwrap_or(1);
            MANY.at(file.path, first, what)
        })
    });
    all.collect()
}
