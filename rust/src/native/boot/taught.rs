//! `.cdeck/` in a project's root: what working on it has taught. One small file a rule or a fact;
//! the index is made from them here, so none can be missing from it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::front::Page;
use crate::native::opinion::signs::SHORTEST;

/// For all rules without a `when`, in bytes: some 500 tokens.
const ALWAYS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub about: String,
    /// When its subject comes up; a rule without one is always in force.
    pub when: Option<String>,
    /// The line of the harness's own text that it stands in for.
    pub replaces: Option<String>,
    /// What a breach of it holds, so that code sees one.
    pub sign: Option<String>,
    /// The person made a gate of its sign.
    pub refuses: bool,
    /// It holds by its sign alone now.
    pub is_silent: bool,
    pub is_of_failures: bool,
    pub body: String,
    pub path: PathBuf,
}

impl Entry {
    /// A note by its name, its head and its text.
    #[must_use]
    pub fn of(name: String, page: &Page, path: PathBuf) -> Self {
        let is = |key: &str| page.text(key).is_some_and(|v| v == "yes" || v == "true");
        Self {
            about: page.text("description").unwrap_or_else(|| name.clone()),
            when: page.text("when"),
            replaces: page.text("replaces"),
            sign: page.text("sign").filter(|s| s.chars().count() >= SHORTEST),
            refuses: is("refuse"),
            is_silent: is("silent"),
            is_of_failures: page.text("from").is_some_and(|from| from == "failures"),
            body: page.body.trim().to_owned(),
            name,
            path,
        }
    }

    /// What a rule is called where it is told, which is how the house counts it.
    #[must_use]
    pub fn place(&self) -> String {
        format!(".cdeck/rules/{}.md", self.name)
    }

    /// All it says, in one line.
    #[must_use]
    pub fn line(&self) -> String {
        in_one_line(&self.about, &self.body)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Taught {
    pub rules: Vec<Entry>,
    /// The rules that are told no more, since looking for their sign is enough.
    pub silent: Vec<Entry>,
    pub memory: Vec<Entry>,
}

impl Taught {
    #[must_use]
    pub fn read(folder: &Path) -> Self {
        let rules = entries(&folder.join("rules"));
        let (silent, rules) = rules
            .into_iter()
            .partition(|r| r.is_silent && r.sign.is_some());
        Self {
            rules,
            silent,
            memory: entries(&folder.join("memory")),
        }
    }

    /// The harness's text with what this project's rules put in the place of its lines, and the
    /// rules that are always in force. A window may be tried without some, named by their places.
    #[must_use]
    pub fn applied(&self, text: &str, left_out: &BTreeSet<String>) -> String {
        let is_told = |r: &&Entry| r.when.is_none() && !left_out.contains(&r.place());
        let always = || self.rules.iter().filter(is_told);
        let mut out = String::with_capacity(text.len());
        let (mut section, mut n) = ("", 0);
        let mut skipping = false;
        for line in text.lines() {
            if let Some(title) = line.strip_prefix("# ") {
                (section, n, skipping) = (section_of(title), 0, false);
            } else if line.starts_with("- ") {
                n += 1;
                let id = format!("{section}.{n}");
                let by = always().find(|r| !section.is_empty() && r.replaces.as_ref() == Some(&id));
                skipping = by.is_some();
            } else if !line.starts_with(' ') {
                skipping = false;
            }
            if !skipping {
                out.push_str(line);
                out.push('\n');
            }
        }
        let mut room = ALWAYS;
        let rules: String = always()
            .map(|r| format!("- {}\n", r.line()))
            .take_while(|line| {
                let fits = line.len() <= room;
                room = room.saturating_sub(line.len());
                fits
            })
            .collect();
        if !rules.is_empty() {
            out.push_str("\n# What this project has taught\n\n");
            out.push_str(&rules);
        }
        out
    }

    /// A line for each fact that is known, and where it is.
    #[must_use]
    pub fn index(&self, root: &Path) -> String {
        let line = |m: &Entry| {
            let at = m.path.strip_prefix(root).unwrap_or(&m.path);
            format!("- {}: {}\n", crate::model::spelling::worded(at), m.about)
        };
        self.memory.iter().map(line).collect()
    }
}

/// The sections whose lines a project may replace.
#[must_use]
pub fn section_of(title: &str) -> &'static str {
    match title {
        "How to work" => "work",
        "How to go about it" => "guide",
        "How to write" => "write",
        _ => "",
    }
}

fn in_one_line(about: &str, body: &str) -> String {
    let body: Vec<&str> = body.split_whitespace().collect();
    if body.is_empty() {
        about.to_owned()
    } else {
        format!("{about} {}", body.join(" "))
    }
}

/// The notes in a folder and those below it.
#[must_use]
pub fn entries(folder: &Path) -> Vec<Entry> {
    super::markdown_in(folder)
        .into_iter()
        .filter_map(|path| {
            let page = Page::of(&std::fs::read_to_string(&path).ok()?);
            let name = path.file_stem()?.to_string_lossy().into_owned();
            Some(Entry::of(name, &page, path))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::testkit::scratch;
    use super::*;

    #[test]
    fn a_rule_stands_in_for_a_line_and_facts_about_the_program_stay() {
        let at = scratch("");
        at.work(
            ".cdeck/rules/emulator.md",
            "---\ndescription: Start the emulator first.\nreplaces: work.2\n---\nWith `make emu`.",
        );
        at.work(
            ".cdeck/rules/sql.md",
            "---\ndescription: d\nwhen: edit *.sql\n---\nx",
        );
        at.work(
            ".cdeck/rules/tag.md",
            "---\ndescription: No tags.\nreplaces: works.1\n---\n",
        );
        at.work(
            ".cdeck/memory/retries.md",
            "---\ndescription: Webhooks retry 3 times.\n---\nx",
        );
        let taught = Taught::read(&at.places.own());
        let text =
            "# How this works\n\n- a fact\n\n# How to work\n\n- one\n- two\n  goes on\n- three\n";
        assert_eq!(
            taught.applied(text, &BTreeSet::new()),
            "# How this works\n\n- a fact\n\n# How to work\n\n- one\n- three\n\n# What this project has taught\n\n- Start the emulator first. With `make emu`.\n- No tags.\n"
        );
        assert_eq!(
            taught.index(&at.places.root),
            "- .cdeck/memory/retries.md: Webhooks retry 3 times.\n"
        );
    }
}
