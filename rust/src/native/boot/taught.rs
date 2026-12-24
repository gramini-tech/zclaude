//! `.cdeck/` in a project's root: what working on it has taught. One small file a rule or a fact;
//! the index is made from them here, so none can be missing from it.

use std::path::{Path, PathBuf};

use super::front::Page;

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
    pub body: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Taught {
    pub rules: Vec<Entry>,
    pub memory: Vec<Entry>,
}

impl Taught {
    #[must_use]
    pub fn read(folder: &Path) -> Self {
        Self {
            rules: entries(&folder.join("rules")),
            memory: entries(&folder.join("memory")),
        }
    }

    /// The harness's text with what this project's rules put in the place of its lines, and the
    /// rules that are always in force.
    #[must_use]
    pub fn applied(&self, text: &str) -> String {
        let always = || self.rules.iter().filter(|r| r.when.is_none());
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
            .map(|r| format!("- {}\n", in_one_line(&r.about, &r.body)))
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
            format!("- {}: {}\n", at.display(), m.about)
        };
        self.memory.iter().map(line).collect()
    }
}

/// The sections whose lines a project may replace.
#[must_use]
pub fn section_of(title: &str) -> &'static str {
    match title {
        "How to work" => "work",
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
            Some(Entry {
                about: page.text("description").unwrap_or_else(|| name.clone()),
                when: page.text("when"),
                replaces: page.text("replaces"),
                body: page.body.trim().to_owned(),
                name,
                path,
            })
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
            taught.applied(text),
            "# How this works\n\n- a fact\n\n# How to work\n\n- one\n- three\n\n# What this project has taught\n\n- Start the emulator first. With `make emu`.\n- No tags.\n"
        );
        assert_eq!(
            taught.index(&at.places.root),
            "- .cdeck/memory/retries.md: Webhooks retry 3 times.\n"
        );
    }
}
