//! The verdict of a reader who did not write the work: it stands in the document as it was said, and
//! one that the whole of it falls ends it, unless the person orders otherwise.

use super::exits::{answers, unasked};
use crate::native::opinion::Work;
use crate::native::tools::list::said_after;

/// How the line of a verdict begins, and one that ends the work.
const VERDICT: &str = "Verdict:";
const FALLS: &str = "falls";
/// How the line begins that has the person's words to go on all the same.
const ORDERED: &str = "Ordered:";
/// What Markdown may put around a line.
const MARKS: [char; 5] = ['*', '_', '`', '>', ' '];

/// The line of a text that begins so, without its marks.
fn line<'a>(text: &'a str, begins: &str) -> Option<&'a str> {
    let mut lines = text.lines().rev().map(|line| line.trim_matches(MARKS));
    lines.find(|line| line.starts_with(begins))
}

/// What comes after the first word of such a line.
fn after<'a>(line: &'a str, begins: &str) -> &'a str {
    line.strip_prefix(begins)
        .unwrap_or(line)
        .trim_matches(MARKS)
}

/// The last verdict of a child that was given these words; an error says why there is none.
fn given(work: &Work<'_>, words: &str) -> Result<String, String> {
    let answers = answers(work, words);
    let last = answers.last().ok_or_else(|| unasked(words))?;
    let verdict = line(last, VERDICT);
    verdict.map(str::to_owned).ok_or_else(|| {
        format!("the reader's answer has no line that begins with `{VERDICT}`: `tell` it to end with one")
    })
}

fn is_ordered(work: &Work<'_>, part: &str) -> bool {
    let quote = line(part, ORDERED).map(|line| after(line, ORDERED).trim_matches('"'));
    quote.is_some_and(|quote| said_after(work, None, quote, 0).is_some())
}

/// Whether the reader has ended the work, and the person has not ordered it.
pub(super) fn ends_it(work: &Work<'_>, words: &str, part: &str) -> bool {
    let falls = |line: String| after(&line, VERDICT).to_lowercase().starts_with(FALLS);
    given(work, words).is_ok_and(falls) && !is_ordered(work, part)
}

/// What keeps the work from going on past the verdict.
pub(super) fn unmet(work: &Work<'_>, words: &str, name: &str, part: &str) -> Vec<String> {
    let line = match given(work, words) {
        Ok(line) => line,
        Err(why) => return vec![why],
    };
    let mut unmet = Vec::new();
    if !part.contains(&line) {
        unmet.push(format!(
            "{name:?} does not have the reader's line word for word: {line}"
        ));
    }
    if ends_it(work, words, part) {
        unmet.push(format!(
            "the reader finds that the whole of it falls, so it ends here. Say so to the user in your first sentence, with the fact, then give at least two other ways that work differently and the one you would take. A new observation and another reader can change the verdict; without one it goes on only in the user's own words, as a line `{ORDERED} \"…\"` in {name:?}"
        ));
    }
    unmet
}
