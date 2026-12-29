//! What the person and the project have written for an agent to follow: `CLAUDE.md` and its kin,
//! word for word, each file once, each under its path.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::Places;
use super::front::Page;
use super::settings::managed;

/// How deep one file may draw in another.
const DEPTH: usize = 5;
/// A larger file is no instruction.
const FILE_MAX: u64 = 1024 * 1024;

/// One file's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instructions {
    /// In the order they are told: the person's first, then from the outermost folder inwards.
    pub always: Vec<Told>,
    /// Rules for some paths only.
    pub when: Vec<When>,
    /// What is wrong with them, a line each.
    pub notes: Vec<String>,
    /// The files that the person does without, as patterns of whole paths.
    without: Vec<String>,
}

/// A rule that is told when a file it is about is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    pub paths: Vec<String>,
    /// The folder its paths start from.
    pub from: PathBuf,
    pub told: Told,
}

impl Instructions {
    #[must_use]
    pub fn read(at: &Places, home: Option<PathBuf>, without: &[String]) -> Self {
        let mut reader = Reader {
            home,
            out: Self::default(),
            seen: BTreeSet::new(),
        };
        // What holds for the whole machine cannot be left out.
        reader.file(&managed().join("CLAUDE.md"), DEPTH);
        without.clone_into(&mut reader.out.without);
        reader.file(&at.config.join("CLAUDE.md"), DEPTH);
        reader.rules(&at.config.join("rules"), &at.root);
        let persons = reader.out.always.len();
        let mut folders: Vec<&Path> = at.cwd.ancestors().collect();
        folders.reverse();
        for folder in &folders {
            reader.folder(folder);
        }
        if reader.out.always.len() == persons {
            for folder in &folders {
                reader.file(&folder.join("AGENTS.md"), DEPTH);
            }
        }
        if reader.out.always.len() == persons {
            reader.file(&at.root.join(".github/copilot-instructions.md"), DEPTH);
        }
        if reader.out.always.len() == persons {
            reader.file(&at.root.join("GEMINI.md"), DEPTH);
        }
        reader.out
    }

    /// What is to be told once `file` has been read: the files of the folders between the
    /// session's and it, and the rules that are about it.
    #[must_use]
    pub fn about(&self, file: &Path, cwd: &Path) -> Vec<Told> {
        let mut reader = Reader {
            home: std::env::home_dir(),
            out: Self {
                without: self.without.clone(),
                ..Self::default()
            },
            seen: BTreeSet::new(),
        };
        let mut folders: Vec<&Path> = file
            .ancestors()
            .skip(1)
            .take_while(|f| *f != cwd && f.starts_with(cwd))
            .collect();
        folders.reverse();
        for folder in folders {
            let before = reader.out.always.len();
            reader.folder(folder);
            if reader.out.always.len() == before {
                reader.file(&folder.join("AGENTS.md"), DEPTH);
            }
        }
        let mut told = reader.out.always;
        let rules = self.when.iter().chain(&reader.out.when);
        told.extend(rules.filter(|w| w.is_about(file)).map(|w| w.told.clone()));
        told
    }
}

impl When {
    fn is_about(&self, file: &Path) -> bool {
        let Ok(inside) = file.strip_prefix(&self.from) else {
            return false;
        };
        self.paths.iter().any(|p| super::matches(p, inside))
    }
}

struct Reader {
    home: Option<PathBuf>,
    out: Instructions,
    seen: BTreeSet<PathBuf>,
}

impl Reader {
    fn folder(&mut self, folder: &Path) {
        self.file(&folder.join("CLAUDE.md"), DEPTH);
        // In the home folder it is the setup of the login without a profile. This session has its
        // own, which is that very text, or stands in its place.
        if self.home.as_deref() != Some(folder) {
            self.file(&folder.join(".claude/CLAUDE.md"), DEPTH);
            self.rules(&folder.join(".claude/rules"), folder);
        }
        self.file(&folder.join("CLAUDE.local.md"), DEPTH);
    }

    /// The text of a file that was not told yet.
    fn fresh(&mut self, path: &Path) -> Option<String> {
        let real = crate::model::spelling::real(path).ok()?;
        let meta = std::fs::metadata(&real).ok()?;
        let without = &self.out.without;
        let is_left_out = without
            .iter()
            .any(|one| super::matches(one, &real) || super::matches(one, path));
        if !meta.is_file() || is_left_out || !self.seen.insert(real.clone()) {
            return None;
        }
        if meta.len() > FILE_MAX {
            self.out
                .notes
                .push(format!("{} is over 1 MB and was left out.", path.display()));
            return None;
        }
        std::fs::read_to_string(&real).ok()
    }

    fn file(&mut self, path: &Path, depth: usize) {
        let Some(text) = self.fresh(path) else {
            return;
        };
        let text = text.trim_start_matches('\u{feff}').trim().to_owned();
        if text.is_empty() {
            return;
        }
        let drawn = imports(&text);
        self.out.always.push(Told {
            path: path.to_owned(),
            text,
        });
        self.draw(path, drawn, depth);
    }

    fn draw(&mut self, from: &Path, names: Vec<String>, depth: usize) {
        for name in names {
            let at = self.resolve(from, &name);
            let looks_meant = name.starts_with(['~', '.', '/'])
                || Path::new(&name).extension().is_some_and(|e| e == "md");
            if !at.is_file() {
                if looks_meant {
                    let from = from.display();
                    self.out
                        .notes
                        .push(format!("{from} draws in @{name}, which is not there."));
                }
                continue;
            }
            if depth == 0 {
                self.out.notes.push(format!(
                    "@{name} in {} is more than {DEPTH} files deep and was left out.",
                    from.display()
                ));
                continue;
            }
            self.file(&at, depth - 1);
        }
    }

    fn resolve(&self, from: &Path, name: &str) -> PathBuf {
        if let Some(rest) = name.strip_prefix("~/")
            && let Some(home) = &self.home
        {
            return home.join(rest);
        }
        from.parent().unwrap_or(from).join(name)
    }

    /// Every rule in a folder and those below it, by name.
    fn rules(&mut self, folder: &Path, from: &Path) {
        for path in super::markdown_in(folder) {
            let Some(text) = self.fresh(&path) else {
                continue;
            };
            let page = Page::of(&text);
            let paths = page.list("paths");
            let drawn = imports(&page.body);
            let told = Told {
                path: path.clone(),
                text: page.body.trim().to_owned(),
            };
            if told.text.is_empty() {
                continue;
            }
            if paths.is_empty() {
                self.out.always.push(told);
                self.draw(&path, drawn, DEPTH);
            } else {
                self.out.when.push(When {
                    paths,
                    from: from.to_owned(),
                    told,
                });
            }
        }
    }
}

/// The files that a text draws in: `@path` at the start of a word, outside code.
#[must_use]
pub fn imports(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || !line.contains('@') {
            continue;
        }
        // Between two backticks is code: every second piece.
        for piece in line.split('`').step_by(2) {
            let mut before = ' ';
            for (at, c) in piece.char_indices() {
                if c == '@' && before.is_whitespace() {
                    let name: String = piece
                        .get(at + 1..)
                        .unwrap_or_default()
                        .chars()
                        .take_while(|c| !c.is_whitespace())
                        .collect();
                    let name = name.trim_end_matches([',', ';', ':', ')', '"', '\'']);
                    // The full stop that ends a sentence is not the path's.
                    let name = name.strip_suffix('.').unwrap_or(name);
                    if !name.is_empty() {
                        names.push(name.to_owned());
                    }
                }
                before = c;
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{Scratch, scratch};
    use super::*;

    fn told(at: &Scratch) -> Vec<String> {
        let all = Instructions::read(&at.places, std::env::home_dir(), &[]);
        all.always
            .iter()
            .map(|t| t.text.lines().next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn the_persons_come_first_then_from_the_outermost_folder_inwards() {
        let at = scratch("api");
        at.config("CLAUDE.md", "mine\n@more/one.md");
        at.config("more/one.md", "drawn in\n@../CLAUDE.md");
        at.config("rules/b.md", "rule b");
        at.config("rules/a.md", "rule a");
        at.work("CLAUDE.md", "project\n`@not/this.md` and me@example.com");
        at.work("CLAUDE.local.md", "local");
        at.work(".claude/rules/x.md", "rule x");
        at.work("api/CLAUDE.md", "inner");
        at.work("AGENTS.md", "not told: there is a CLAUDE.md");
        assert_eq!(
            told(&at),
            [
                "mine", "drawn in", "rule a", "rule b", "project", "rule x", "local", "inner"
            ]
        );
    }

    #[test]
    fn the_setup_in_the_home_folder_is_no_projects() {
        let at = scratch("");
        at.config("CLAUDE.md", "mine");
        at.work("AGENTS.md", "agents");
        let home = at.places.root.parent().unwrap().to_owned();
        std::fs::create_dir_all(home.join(".claude/rules")).unwrap();
        std::fs::write(home.join(".claude/CLAUDE.md"), "the default login's").unwrap();
        std::fs::write(home.join(".claude/rules/a.md"), "a rule of it").unwrap();
        let told = |home: Option<PathBuf>| {
            let all = Instructions::read(&at.places, home, &[]).always;
            all.into_iter().map(|one| one.text).collect::<Vec<_>>()
        };
        assert_eq!(told(Some(home)), ["mine", "agents"]);
        assert_eq!(
            told(None),
            ["mine", "the default login's", "a rule of it"],
            "another outer folder's is read"
        );
    }

    #[test]
    fn without_a_claude_md_its_kin_are_read() {
        let at = scratch("");
        at.config("CLAUDE.md", "mine");
        at.work("GEMINI.md", "gemini");
        assert_eq!(told(&at), ["mine", "gemini"]);
        at.work(".github/copilot-instructions.md", "copilot");
        assert_eq!(told(&at), ["mine", "copilot"]);
        at.work("AGENTS.md", "agents");
        assert_eq!(told(&at), ["mine", "agents"]);
    }

    #[test]
    fn a_missing_file_is_named_and_a_word_with_an_at_is_not() {
        let at = scratch("");
        at.work("CLAUDE.md", "See @docs/gone.md and ask @reviewer.");
        let all = Instructions::read(&at.places, std::env::home_dir(), &[]);
        assert_eq!(all.always.len(), 1);
        assert_eq!(all.notes.len(), 1, "{:?}", all.notes);
        assert!(all.notes.iter().any(|n| n.contains("docs/gone.md")));
    }

    #[test]
    fn a_rule_for_some_paths_waits_for_one_of_them() {
        let at = scratch("");
        at.work("CLAUDE.md", "project");
        at.work(
            ".claude/rules/db.md",
            "---\npaths:\n  - \"**/*.sql\"\n---\nNever drop.",
        );
        at.work("db/CLAUDE.md", "the database");
        let all = Instructions::read(&at.places, std::env::home_dir(), &[]);
        assert_eq!(all.always.len(), 1);
        let cwd = &at.places.cwd;
        let texts = |file: &str| -> Vec<String> {
            let told = all.about(&cwd.join(file), cwd);
            told.into_iter().map(|t| t.text).collect()
        };
        assert_eq!(texts("db/up/1.sql"), ["the database", "Never drop."]);
        assert_eq!(texts("db/up/1.py"), ["the database"]);
        assert_eq!(texts("main.py"), Vec::<String>::new());
    }
}
