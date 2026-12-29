//! What lies outside the project changes while a model does not: versions, flags, limits, addresses.
//! Where it is seen to go by what it remembers of them, it is told to look them up. A page may be
//! old too, so what holds for the version in use here counts, and that is shown by running it.

use std::collections::BTreeSet;

use super::{Note, SHOWN, is_failed};
use crate::native::opinion::{Change, Step, Wants, Work, words};
use crate::session::block::say_all;
use crate::session::event::{Body, RunEnd};

/// The rule that a fault of something outside is looked up before it is experimented with.
const LOOK_UP: &str = "08.3";
/// The rule that a version which a model remembers is a guess.
const VERSION: &str = "02.31";

/// How tools say that something of theirs is not as it was called.
const NOT_SO: [&str; 18] = [
    "could not find a version that",
    "error: no matching package",
    "failed to select a version for",
    "has no attribute",
    "illegal option",
    "invalid choice",
    "invalid option",
    "is not a known",
    "model_not_found",
    "no matching version found",
    "no such option",
    "no such subcommand",
    "unexpected argument",
    "unexpected keyword argument",
    "unknown command",
    "unknown flag",
    "unknown option",
    "unrecognized",
];

/// Whether a call read how something outside is: a page, a search, a program's own help.
fn looks_up(step: &Step<'_>) -> bool {
    if step.name == "web" {
        return *step.how == RunEnd::Ok;
    }
    let is_help = |word: &String| matches!(word.as_str(), "--help" | "-h" | "help" | "man");
    step.command()
        .is_some_and(|command| words(command).iter().any(is_help))
}

fn is_not_so(step: &Step<'_>) -> bool {
    let said = step.said().to_lowercase();
    step.command().is_some() && is_failed(step) && NOT_SO.iter().any(|sign| said.contains(sign))
}

/// Something outside was called a second time in a way that it does not know, and nobody has
/// looked up how it is called.
pub(super) fn again(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    if !is_not_so(now) {
        return None;
    }
    let since = work.steps().iter().rev().take_while(|s| !looks_up(s));
    // Once: at the second.
    (since.filter(|s| is_not_so(s)).count() == 1).then(|| {
        let text = "That is the second call that a tool or library does not know in this form. If it is no part of this project, do not try a third from memory: find out which version is here, read its own help or its maker's page for that version (`web`), and go by that.";
        let key = now.key().unwrap_or_default();
        Note::new(LOOK_UP, Wants::Leave, vec![key], text.to_owned())
    })
}

/// The registry of the packages that a file names, if it is one that says what a project depends on.
fn registry(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or_default();
    let is_list = std::path::Path::new(name)
        .extension()
        .is_some_and(|e| e == "txt");
    match name {
        "Cargo.toml" => Some("cargo"),
        "Gemfile" => Some("rubygems"),
        "go.mod" => Some("go"),
        "package.json" => Some("npm"),
        "pyproject.toml" => Some("pypi"),
        _ => (name.starts_with("requirements") && is_list).then_some("pypi"),
    }
}

/// The package that a line of such a file asks for at a version; its own version is none.
fn pinned(line: &str) -> Option<&str> {
    const OWN: [&str; 8] = [
        "edition",
        "engines",
        "go",
        "node",
        "python",
        "requires-python",
        "rust-version",
        "version",
    ];
    let line = line
        .trim()
        .trim_start_matches("gem ")
        .trim_start_matches("require ");
    let line = line.trim_start_matches(['"', '\'', '-', ' ']);
    let is_name = |c: char| c.is_alphanumeric() || "-_./@".contains(c);
    let end = line.find(|c| !is_name(c)).unwrap_or(line.len());
    let (name, rest) = line.split_at_checked(end)?;
    let is_asked = !rest.is_empty() && rest.contains(|c: char| c.is_ascii_digit());
    let is_other = !name.contains(char::is_alphabetic)
        || OWN.contains(&name)
        || rest.contains("path =")
        || line.starts_with('#');
    (is_asked && !is_other).then_some(name)
}

/// A dependency was written down at a version that nothing in this session has shown.
pub(super) fn remembered(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let is_about = now.touched.iter().any(|t| registry(&t.path).is_some());
    if now.name != "edit" || !is_about {
        return None;
    }
    let changes = work.changes(now);
    let added: Vec<(&str, &str)> = changes.iter().flat_map(versions).collect();
    if added.is_empty() {
        return None;
    }
    // A file of this project that names it says what is used here, not what there is today; but it
    // is no memory, and one version in all of a project is right.
    let seen: Vec<String> = work.steps().iter().map(Step::said).collect();
    let is_unseen = |(_, name): &(&str, &str)| !seen.iter().any(|said| said.contains(*name));
    let unseen: BTreeSet<(&str, &str)> = added.into_iter().filter(is_unseen).collect();
    if unseen.is_empty() {
        return None;
    }
    let unseen = unseen.into_iter().take(SHOWN);
    let names: Vec<String> = unseen.map(|(of, name)| format!("{of}:{name}")).collect();
    let text = format!(
        "{} stands there at a version that nothing in this session has shown. A remembered version is a guess, and a remembered name may be of nothing: ask for the newest stable one, `web` {}, before you build on it.",
        names.join(", "),
        serde_json::json!({ "packages": names })
    );
    Some(Note::new(VERSION, Wants::Change, names, text))
}

/// The packages that a change asks for at a version, each with its registry.
fn versions(change: &Change) -> impl Iterator<Item = (&'static str, &str)> {
    let registry = registry(&change.path);
    let added = change.added.iter();
    added.filter_map(move |(_, line)| Some((registry?, pinned(line)?)))
}

/// The addresses and exact versions in a text.
fn exact(text: &str) -> BTreeSet<&str> {
    let is_end = |c: char| c.is_whitespace() || "`\"'<>()[]{},;|*".contains(c);
    let words = text
        .split(is_end)
        .map(|w| w.trim_end_matches(['.', ':', '!', '?', '/']));
    words.filter(|w| is_address(w) || is_version(w)).collect()
}

fn is_address(word: &str) -> bool {
    let rest = word
        .strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"));
    let host = rest.and_then(|rest| rest.split(['/', ':']).next());
    host.is_some_and(|host| {
        host.contains('.')
            && host.contains(char::is_alphabetic)
            && !["example.com", "example.org", ".local", ".test"]
                .iter()
                .any(|own| host.ends_with(own))
    })
}

/// `1.2.3` and `v1.2.3`; not a date, nor the address of a machine.
fn is_version(word: &str) -> bool {
    let numbers = word.strip_prefix('v').unwrap_or(word);
    let parts: Vec<&str> = numbers.split('.').collect();
    let is_number =
        |p: &&str| !p.is_empty() && p.len() < 5 && p.bytes().all(|b| b.is_ascii_digit());
    matches!(parts.as_slice(), [major, _, _] if major.len() < 4) && parts.iter().all(is_number)
}

/// What the final message names of the world outside that stands nowhere in what the session has
/// read, been told or written: it comes from the model's memory.
#[must_use]
pub fn from_memory(work: &Work<'_>, message: &str) -> Option<Note> {
    let mut named = exact(message);
    for event in &work.events {
        if named.is_empty() {
            return None;
        }
        let text = match &event.body {
            Body::Ran { shown, .. } => say_all(shown),
            Body::Said { content, .. } => say_all(content),
            Body::Told { text, quoted, .. } => {
                format!("{text}\n{}", quoted.as_deref().unwrap_or_default())
            }
            Body::Window { system, .. } => work.piles.text(system).unwrap_or_default(),
            _ => continue,
        };
        named.retain(|name| !text.contains(name));
    }
    // What it wrote into the project itself it knows.
    for step in work.steps().iter().filter(|s| s.name != "web") {
        let wrote = step.input.to_string();
        named.retain(|name| !wrote.contains(name));
    }
    if named.is_empty() {
        return None;
    }
    let named: Vec<String> = named.into_iter().take(SHOWN).map(str::to_owned).collect();
    let text = format!(
        "Your message names {}, which stands in nothing that you have read here. Look it up (`web`) and correct what is not so, or say that it is from memory.",
        named.join(", ")
    );
    Some(Note::new(LOOK_UP, Wants::Change, named, text))
}
