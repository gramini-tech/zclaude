//! Finding among everything that is there beyond the fixed tools.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::shown::schema;
use crate::native::boot::skills::{Skill, first_sentence};
use crate::native::mcp::{Card, Offer};

/// Tools that a search shows with how to call them.
const FOUND: usize = 8;

/// What there is to look through.
pub struct Known<'a> {
    pub skills: Vec<&'a Skill>,
    pub cards: BTreeMap<String, Card>,
    /// The servers of which nobody knows what they offer, and why.
    pub unknown: BTreeMap<String, String>,
    /// The servers that the person can add by name, and what each is for.
    pub addable: Vec<(&'a str, &'a str)>,
    /// What is done without a server, by the name of what it is about, and how.
    pub instead: &'a BTreeMap<String, String>,
}

impl Known<'_> {
    /// What fits `words`, best first; without any, everything by name.
    pub fn find(&self, words: &str) -> String {
        let words: Vec<String> = words
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 1)
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return self.list();
        }
        let mut out = self.tools_for(&words);
        let skills = self.skills.iter();
        let fits = skills.filter(|s| score(&words, &s.name, &s.about) > 1);
        for skill in fits.take(FOUND) {
            let about = first_sentence(&skill.about, 300);
            let _ = writeln!(out, "skill {}: {about}", skill.name);
        }
        for (name, stand) in &self.unknown {
            let _ = writeln!(out, "{name}: {stand}");
        }
        for (name, about) in &self.addable {
            if score(&words, name, about) > 0 {
                let _ = writeln!(
                    out,
                    "{name}: not set up here. {about}. The user adds it with `/mcp add {name}`."
                );
            }
        }
        for (name, how) in self.instead {
            if score(&words, name, "") > 0 {
                let _ = writeln!(out, "{how}");
            }
        }
        if out.is_empty() {
            return format!("Nothing matches. {}", self.list());
        }
        out
    }

    fn tools_for(&self, words: &[String]) -> String {
        let mut tools: Vec<(usize, &str, &Offer)> = self
            .cards
            .iter()
            .flat_map(|(server, card)| card.tools.iter().map(move |t| (server.as_str(), t)))
            .map(|(server, t)| {
                let fits = score(words, &format!("{server} {}", t.name), &t.about);
                (fits, server, t)
            })
            .filter(|(fits, ..)| *fits > 0)
            .collect();
        tools.sort_by_key(|(fits, ..)| std::cmp::Reverse(*fits));
        let mut out = String::new();
        for (_, server, tool) in tools.iter().take(FOUND) {
            let (about, input) = (tool.about.trim(), schema(&tool.input));
            let _ = writeln!(out, "{server}.{}: {about}\n  input: {input}", tool.name);
        }
        if tools.len() > FOUND {
            let _ = writeln!(out, "[{} more tools match]", tools.len() - FOUND);
        }
        out
    }

    fn list(&self) -> String {
        let mut lines = self.unknown.clone();
        lines.extend(self.cards.iter().map(|(name, card)| {
            let tools = names(card.tools.iter().map(|t| &*t.name));
            (name.clone(), tools)
        }));
        let mut out = String::new();
        for (name, line) in lines {
            let _ = writeln!(out, "{name}: {line}");
        }
        let skills = names(self.skills.iter().map(|s| &*s.name));
        let _ = writeln!(out, "skills: {skills}");
        if !self.addable.is_empty() {
            let addable = names(self.addable.iter().map(|(name, _)| *name));
            let _ = writeln!(out, "the user can add with `/mcp add <name>`: {addable}");
        }
        out
    }
}

/// How well something with this name fits the words.
fn score(words: &[String], name: &str, about: &str) -> usize {
    let (name, about) = (name.to_lowercase(), about.to_lowercase());
    let of = |w: &String| 3 * usize::from(name.contains(w)) + usize::from(about.contains(w));
    words.iter().map(of).sum()
}

pub fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = names.collect();
    if all.is_empty() {
        "none".to_owned()
    } else {
        all.join(", ")
    }
}
