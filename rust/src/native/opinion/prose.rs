//! Prose that an edit or a commit message adds, read for the marks of a text that nobody wrote.

use super::checks::{Note, SHOWN};
use super::gates::has_word;
use super::{Step, Wants, Work, is_prose, words};
use crate::native::command::parts;

const PREAMBLES: [&str; 14] = [
    "it's worth noting",
    "it's important to understand",
    "that said",
    "to be clear",
    "in essence",
    "at its core",
    "fundamentally",
    "moreover,",
    "furthermore,",
    "additionally,",
    "in conclusion",
    "this section explains",
    "to put it simply",
    "the honest answer is",
];
const BANNED: [&str; 26] = [
    "delve",
    "crucial",
    "robust",
    "seamless",
    "leverage",
    "landscape",
    "realm",
    "testament",
    "tapestry",
    "underscore",
    "pivotal",
    "myriad",
    "meticulous",
    "nuanced",
    "holistic",
    "elevate",
    "unlock",
    "foster",
    "resonate",
    "genuinely",
    "deliberately",
    "really",
    "honestly",
    "actually",
    "virtually",
    "plays a vital role",
];

/// The faults, each with its rule and what it is called.
const FAULTS: [(&str, &str); 4] = [
    ("09.1", "em dashes"),
    ("09.2", "one contrast after another (\"not X but Y\")"),
    ("09.4", "a preamble or a filler transition"),
    ("09.5", "a banned word"),
];
/// One contrast is a sentence, several are a manner.
const CONTRASTS: usize = 3;

fn faults_in(text: &str) -> [bool; 4] {
    let text = text.to_lowercase();
    let then_but = |(at, _): (usize, &str)| {
        let rest = text.get(at..).unwrap_or_default();
        let end = rest.find(['.', ';']).unwrap_or(rest.len());
        rest.get(..end).is_some_and(|r| r.contains(" but "))
    };
    [
        text.contains('\u{2014}'),
        text.contains(", not ")
            || text.match_indices(" not ").any(then_but)
            || (text.contains("isn't ") && text.contains("it's ")),
        PREAMBLES.iter().any(|p| text.contains(p)),
        BANNED.iter().any(|word| has_word(&text, word)),
    ]
}

/// The first rule that these lines break, what that is called, and where.
fn fault(lines: &[(usize, String)]) -> Option<(&'static str, &'static str, Vec<usize>)> {
    let mut found: [Vec<usize>; 4] = Default::default();
    let mut is_fenced = false;
    for (n, line) in lines {
        if line.trim_start().starts_with("```") {
            is_fenced = !is_fenced;
        }
        if is_fenced || line.starts_with("    ") {
            continue;
        }
        // What stands in backticks is quoted.
        let text = line.split('`').step_by(2).collect::<Vec<_>>().join(" ");
        for (at, has) in found.iter_mut().zip(faults_in(&text)) {
            if has {
                at.push(*n);
            }
        }
    }
    let mut each = FAULTS.into_iter().zip(found);
    each.find(|((rule, _), at)| at.len() >= if *rule == "09.2" { CONTRASTS } else { 1 })
        .map(|((rule, what), at)| (rule, what, at))
}

/// The message of a `git commit` on the command line: what `-m` quotes, or a here-document.
fn commit_message(command: &str) -> Option<String> {
    let is_commit = |part: &String| words(part).starts_with(&["git".into(), "commit".into()]);
    if !parts(command).iter().any(is_commit) {
        return None;
    }
    if let Some((_, rest)) = command.split_once("<<") {
        let (mark, body) = rest.split_once('\n')?;
        let mark = mark.trim_matches(['-', ' ', '\'', '"']);
        let lines: Vec<&str> = body.lines().take_while(|l| l.trim() != mark).collect();
        return Some(lines.join("\n"));
    }
    let flags = [" -m ", " -am ", " --message ", " --message="];
    let (_, rest) = flags.iter().find_map(|flag| command.split_once(flag))?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest.get(1..)?.split(quote).next().map(str::to_owned)
}

/// An edit to a document, or a commit message.
pub fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let changes = work.changes(now).into_iter();
    let mut texts: Vec<(String, Vec<(usize, String)>)> = changes
        .filter(|c| is_prose(&c.path))
        .map(|c| (c.path, c.added))
        .collect();
    if let Some(message) = now.command().and_then(commit_message) {
        let lines = message.lines().zip(1..).map(|(t, n)| (n, t.to_owned()));
        texts.push(("the commit message".to_owned(), lines.collect()));
    }
    texts.into_iter().find_map(|(path, lines)| {
        let (rule, what, at) = fault(&lines)?;
        let at: Vec<String> = at.iter().take(SHOWN).map(usize::to_string).collect();
        let text = format!("{path} has {what}, line {}: write it anew.", at.join(", "));
        Some(Note::new(rule, Wants::Change, vec![path], text))
    })
}
