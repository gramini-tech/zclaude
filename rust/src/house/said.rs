//! What the person says to be kept, found in their words as they say them: standing things, which
//! become rules, and facts for later.

use std::sync::LazyLock;

use regex::Regex;

use super::{Change, House, Mind, Rig};
use crate::session::event::Fault;

/// Said to whoever reads: "remember that …", "for later sessions remember: …".
static KEEP: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let told = r"(?i)^(?:please,? |(?P<before>.*[ ,;]))?remember(?:: *| that | this: *| (?P<bare>))(?P<what>\S.*)$";
    Regex::new(told).ok()
});
/// Before the word: somebody remembers, or somebody does not.
const NOT_TOLD: [&str; 12] = [
    "i", "you", "we", "they", "to", "not", "don't", "can't", "cannot", "must", "who", "should",
];
/// After the bare word: a step of the work, or a question.
const NO_FACT: [&str; 9] = [
    "to", "when", "how", "why", "what", "where", "if", "me", "it",
];
/// More of a kind in one message are no notes but a text.
const MOST: usize = 3;

/// The sentences of a text, each with what ends it.
fn sentences(text: &str) -> Vec<String> {
    // A dot inside a word, as in a file's name, ends no sentence.
    text.split_inclusive(char::is_whitespace)
        .fold(vec![String::new()], |mut all, word| {
            let ends = word.trim_end().ends_with(['.', '!', '?']) || word.ends_with('\n');
            if let Some(last) = all.last_mut() {
                last.push_str(word);
            }
            if ends {
                all.push(String::new());
            }
            all
        })
}

fn bare(sentence: &str) -> &str {
    sentence.trim().trim_end_matches(['.', '!', '?'])
}

fn is_standing(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let start = lower.strip_prefix("please ").unwrap_or(&lower);
    start.starts_with("always ") || start.starts_with("never ") || lower.contains("from now on")
}

/// The sentences that say a standing thing: they begin with the word, or say "from now on".
#[must_use]
pub fn standing_in(text: &str) -> Vec<String> {
    let all = sentences(text);
    let standing = all.iter().map(|s| bare(s)).filter(|s| is_standing(s));
    standing.take(MOST).map(str::to_owned).collect()
}

/// The facts that the person wants kept. Whoever remembers something themselves, or is to remember a
/// step of the work, asks for nothing to be kept.
#[must_use]
pub fn facts_in(text: &str) -> Vec<String> {
    let all = sentences(text);
    let told = all.iter().filter(|s| !s.trim_end().ends_with('?'));
    let told = told.map(|s| bare(s)).filter(|s| !is_standing(s));
    told.filter_map(fact_in).take(MOST).collect()
}

fn fact_in(sentence: &str) -> Option<String> {
    let found = KEEP.as_ref()?.captures(sentence)?;
    let what = found.name("what")?.as_str();
    let before = found.name("before").map_or("", |before| before.as_str());
    // The bare word is an order only where the sentence begins with it.
    let is_order = found.name("bare").is_none()
        || (before.is_empty() && !is_among(what.split_whitespace().next(), &NO_FACT));
    let is_told = !is_among(before.split_whitespace().last(), &NOT_TOLD);
    (is_told && is_order).then(|| what.to_owned())
}

fn is_among(word: Option<&str>, all: &[&str]) -> bool {
    word.is_some_and(|word| all.contains(&word.to_lowercase().as_str()))
}

/// All there is to keep of a message, a note each: its standing sentences are one.
#[must_use]
pub fn to_keep(text: &str) -> Vec<String> {
    let standing = Some(standing_in(text).join(". ")).filter(|rules| !rules.is_empty());
    standing.into_iter().chain(facts_in(text)).collect()
}

/// Remember at once what a message of the person's says to keep.
pub fn hear<M: Mind>(house: &House, text: &str, rig: &Rig<M>) -> Result<Vec<Change>, Fault> {
    let all = to_keep(text);
    all.iter().map(|one| house.remember(one, rig)).collect()
}
