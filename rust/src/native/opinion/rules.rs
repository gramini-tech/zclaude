//! Rules by subject. A rule file says when its subject comes up (`When: edit *.sql | command
//! psql`), and the first call of a window that matches brings the file's statements as one fact.
//! The person's own `ai-rules` folder is read where it is there, else the copy that ships.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::signs::{LEFT_OUT, UNTOLD};
use super::{builtin, command_of, edited, words};
use crate::native::boot::Places;
use crate::native::boot::taught::Taught;
use crate::native::command::parts;
use crate::session::event::{Body, Call};

/// When a rule's subject comes up.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct When {
    /// Of files that are edited.
    pub globs: Vec<String>,
    /// Programs or arguments of commands.
    pub words: Vec<String>,
}

impl When {
    /// `edit a, b | command c`; `None` for a line with neither.
    #[must_use]
    pub fn read(line: &str) -> Option<Self> {
        let mut when = Self::default();
        for side in line.split('|') {
            let (kind, list) = side.trim().split_once(' ')?;
            let entries = split(list);
            match kind {
                "edit" => when.globs.extend(entries),
                "command" => when.words.extend(entries),
                _ => return None,
            }
        }
        (when != Self::default()).then_some(when)
    }

    /// The same of a line that names files alone, as a note may: `edit` goes without saying.
    #[must_use]
    pub fn of_a_note(line: &str) -> Option<Self> {
        Self::read(line).or_else(|| Self::read(&format!("edit {line}")))
    }

    /// Whether a file of the project is one of those it is about.
    #[must_use]
    pub fn names(&self, path: &Path, root: &Path) -> bool {
        let inside = path.strip_prefix(root).unwrap_or(path);
        self.globs.iter().any(|glob| matches(glob, inside))
    }

    fn fits(&self, call: &Call, cwd: &Path, root: &Path) -> bool {
        if call.name == "edit" {
            let is_named = |path: &String| self.names(&cwd.join(path), root);
            if edited(&call.input).iter().any(is_named) {
                return true;
            }
        }
        command_of(&call.name, &call.input).is_some_and(|command| {
            parts(command).iter().any(|part| {
                let words = words(part);
                self.words.iter().any(|w| words.contains(w))
            })
        })
    }
}

/// At commas outside braces.
fn split(list: &str) -> Vec<String> {
    let mut depth = 0_i32;
    list.split(|c| {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        c == ',' && depth <= 0
    })
    .map(|e| e.trim().to_owned())
    .filter(|e| !e.is_empty())
    .collect()
}

/// A glob without a slash is about a file's name wherever it is.
fn matches(glob: &str, path: &Path) -> bool {
    let Ok(built) = globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
    else {
        return false;
    };
    let matcher = built.compile_matcher();
    let by_name = !glob.contains('/') && path.file_name().is_some_and(|n| matcher.is_match(n));
    matcher.is_match(path) || by_name
}

/// One rule: its id, its statement, and its own subject when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: String,
    pub text: String,
    pub when: Option<When>,
}

/// One rule file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    /// The file's name without its ending.
    pub name: String,
    /// What it says of itself before its first rule.
    pub about: String,
    pub when: Option<When>,
    pub rules: Vec<Rule>,
}

impl Area {
    /// The statements, without the lines that say why a rule is there and what holds it.
    #[must_use]
    pub fn read(file: &str, text: &str) -> Self {
        let name = file.rsplit('/').next().unwrap_or(file);
        let mut area = Self {
            name: name.trim_end_matches(".md").to_owned(),
            about: String::new(),
            when: None,
            rules: vec![],
        };
        let mut left_out = false;
        for line in text.lines() {
            let trimmed = line.trim();
            let is_deeper = line.starts_with([' ', '\t']);
            if let Some(id) = id_of(line) {
                left_out = false;
                area.rules.push(Rule {
                    id: id.to_owned(),
                    text: trimmed.to_owned(),
                    when: None,
                });
            } else if let Some(when) = trimmed.strip_prefix("When:") {
                left_out = false;
                match area.rules.last_mut() {
                    Some(rule) if is_deeper => rule.when = When::read(when.trim()),
                    _ => area.when = When::read(when.trim()),
                }
            } else if ["Why:", "Held by:", "Origin:"]
                .iter()
                .any(|p| trimmed.starts_with(p))
            {
                left_out = true;
            } else if trimmed.is_empty() {
                left_out = false;
            } else if let Some(rule) = area.rules.last_mut() {
                if is_deeper && !left_out {
                    rule.text.push('\n');
                    rule.text.push_str(line.trim_end());
                }
            } else if !trimmed.starts_with('#') {
                area.about.push_str(trimmed);
                area.about.push('\n');
            }
        }
        area
    }
}

/// `03.9 ...` or `HW.9 ...` at the start of a line.
fn id_of(line: &str) -> Option<&str> {
    let (id, _) = line.split_once(' ')?;
    let (area, number) = id.split_once('.')?;
    let is_number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let is_pack = (2..=4).contains(&area.len()) && area.bytes().all(|b| b.is_ascii_uppercase());
    (is_number(number) && (is_pack || area.len() == 2 && is_number(area))).then_some(id)
}

/// The rules in force.
#[derive(Debug, Clone, Default)]
pub struct Book {
    pub areas: Vec<Area>,
}

impl Book {
    /// From `ai-rules` in the person's Claude Code folder, else what ships with the program.
    #[must_use]
    pub fn read(at: &Places) -> Self {
        let ours = at.home.join(builtin::FOLDER).join(builtin::RULES);
        [at.config.join("claude-skills").join(builtin::RULES), ours]
            .iter()
            .map(|folder| {
                let mut files = markdown(folder);
                files.extend(markdown(&folder.join("packs")));
                files
            })
            .find(|files| !files.is_empty())
            .map_or_else(Self::default, |files| Self::of(&files))
    }

    /// The project's own rules that have a subject.
    #[must_use]
    pub fn taught(taught: &Taught) -> Self {
        let areas = taught.rules.iter().filter_map(|rule| {
            Some(Area {
                name: rule.place(),
                about: rule.line(),
                when: Some(When::of_a_note(rule.when.as_ref()?)?),
                rules: vec![],
            })
        });
        Self {
            areas: areas.collect(),
        }
    }

    /// Both, the project's own first.
    #[must_use]
    pub fn with(mut self, taught: &Taught) -> Self {
        self.areas.splice(..0, Self::taught(taught).areas);
        self
    }

    /// From (file name, text) pairs.
    #[must_use]
    pub fn of(files: &[(String, String)]) -> Self {
        Self {
            areas: files.iter().map(|(n, t)| Area::read(n, t)).collect(),
        }
    }

    /// The statements of these rules, for a reader.
    #[must_use]
    pub fn statements(&self, ids: &[&str]) -> String {
        let rules = self.areas.iter().flat_map(|a| &a.rules);
        let lines: Vec<&str> = rules
            .filter(|r| ids.contains(&r.id.as_str()))
            .map(|r| r.text.as_str())
            .collect();
        lines.join("\n")
    }

    /// What the calls of one reply bring up that this window has not been told. An area is told
    /// whole once, and a rule with a subject of its own by itself.
    #[must_use]
    pub fn told(
        &self,
        calls: &[Call],
        cwd: &Path,
        root: &Path,
        told: &BTreeMap<String, Value>,
    ) -> Vec<Body> {
        let mut said = Vec::new();
        let mut out = Vec::new();
        let mut tell = |name: &str, text: String| {
            let key = format!("area.{name}");
            if !told.contains_key(&key) && !said.contains(&key) {
                said.push(key.clone());
                // The window goes without this one: that it would have been told is kept.
                let is_told = !told.contains_key(&format!("{UNTOLD}{name}"));
                out.push(Body::Told {
                    key,
                    value: if is_told {
                        json!(true)
                    } else {
                        json!(LEFT_OUT)
                    },
                    text: if is_told { text } else { String::new() },
                    quoted: None,
                });
            }
        };
        let fits = |when: &Option<When>| {
            when.as_ref()
                .is_some_and(|w| calls.iter().any(|c| w.fits(c, cwd, root)))
        };
        for area in &self.areas {
            if fits(&area.when) {
                let own = area.rules.iter().filter(|r| r.when.is_none());
                let lines: Vec<&str> = own.map(|r| r.text.as_str()).collect();
                tell(
                    &area.name,
                    format!(
                        "Rules that hold for what you are about to work on:\n\n{}{}",
                        area.about,
                        lines.join("\n")
                    ),
                );
            }
            for rule in area.rules.iter().filter(|r| fits(&r.when)) {
                tell(&rule.id, rule.text.clone());
            }
        }
        out
    }
}

fn markdown(folder: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut files: Vec<(String, String)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), text))
        })
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::boot::testkit::scratch;

    const DATA: &str = "How data is kept.\n\nWhen: edit **/migrations/**, *.sql | command psql, alembic\n\n03.1 Unknown is unknown.\n  Why: a story.\n    that goes on.\n  Held by: judgement.\n03.2 Money is exact.\n  and stays so.\n  Why: another.\n03.9 A landed migration is frozen.\n  When: command flyway\n";

    fn call(name: &str, input: Value) -> Call {
        Call {
            id: "c".into(),
            name: name.into(),
            input,
        }
    }

    fn keys(told: &[Body]) -> Vec<&str> {
        told.iter()
            .filter_map(|b| match b {
                Body::Told { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_first_call_that_fits_brings_the_statements_once_without_their_reasons() {
        let book = Book::of(&[("03-data.md".into(), DATA.into())]);
        let cwd = Path::new("/work");
        let mut seen = BTreeMap::new();
        let other = call("edit", json!({"changes": [{"path": "a.rs"}]}));
        let read = call("shell", json!({"run": "cat psql.md"}));
        assert_eq!(book.told(&[other, read.clone()], cwd, cwd, &seen), []);
        for first in [
            call(
                "edit",
                json!({"changes": [{"path": "/work/db/migrations/1.py"}]}),
            ),
            call("edit", json!({"path": "q/a.sql", "create": ""})),
            call(
                "shell",
                json!({"run": "cd x && PGHOST=h /usr/bin/psql -c 1"}),
            ),
            call(
                "edit",
                json!({"path": "a", "create": "", "then": "alembic upgrade head"}),
            ),
        ] {
            let told = book.told(&[first.clone(), first], cwd, cwd, &seen);
            assert_eq!(keys(&told), ["area.03-data"]);
        }
        let told = book.told(&[call("shell", json!({"run": "psql"}))], cwd, cwd, &seen);
        let Some(Body::Told { text, .. }) = told.first() else {
            panic!("{told:?}")
        };
        assert!(
            text.contains(
                "How data is kept.\n03.1 Unknown is unknown.\n03.2 Money is exact.\n  and stays so."
            ),
            "{text}"
        );
        for gone in ["Why", "story", "goes on", "Held by", "03.9", "When"] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
        seen.insert("area.03-data".to_owned(), json!(true));
        assert_eq!(
            book.told(&[call("shell", json!({"run": "psql"}))], cwd, cwd, &seen),
            []
        );
        let told = book.told(
            &[call("shell", json!({"run": "flyway migrate"}))],
            cwd,
            cwd,
            &seen,
        );
        assert_eq!(keys(&told), ["area.03.9"]);
    }

    #[test]
    fn a_rule_of_the_project_is_told_when_its_files_are_touched_from_any_folder() {
        let at = scratch("");
        let rule = |name: &str, when: &str| {
            let text = format!("---\ndescription: About {name}.\n{when}---\nDo it.");
            at.work(&format!(".cdeck/rules/{name}.md"), &text);
        };
        rule("store", "when: store/**, *.rules\n");
        rule("make", "when: command make\n");
        rule("always", "");
        let taught = Taught::read(&at.places.own());
        let book = Book::of(&[("03-data.md".into(), DATA.into())]).with(&taught);
        let (root, seen) = (&at.places.root, BTreeMap::new());
        let told = |cwd: &Path, call: Call| book.told(&[call], cwd, root, &seen);
        let edit = |path: &str| call("edit", json!({ "path": path, "create": "" }));
        let deep = root.join("store/orders");
        assert_eq!(
            keys(&told(&deep, edit("a.rs"))),
            ["area..cdeck/rules/store.md"]
        );
        assert_eq!(keys(&told(root, edit("src/store/a.rs"))), [""; 0]);
        let ran = told(root, call("shell", json!({"run": "make all"})));
        let [Body::Told { key, text, .. }] = &*ran else {
            panic!("{ran:?}")
        };
        assert_eq!(key, "area..cdeck/rules/make.md");
        assert!(text.ends_with("About make. Do it."), "{text}");
    }

    #[test]
    fn a_line_that_names_no_subject_is_none() {
        assert_eq!(When::read("sometimes"), None);
        assert_eq!(When::read("read *.sql"), None);
        let when = When::read("edit src/**/*.{ts,tsx} | command make").unwrap();
        assert_eq!(when.globs, ["src/**/*.{ts,tsx}"]);
        assert_eq!(when.words, ["make"]);
    }

    #[test]
    fn the_persons_folder_comes_before_what_ships() {
        let at = scratch("");
        assert_eq!(Book::read(&at.places).areas.len(), 0);
        let ships = at.places.home.join("skills/ai-rules/rules");
        std::fs::create_dir_all(&ships).unwrap();
        std::fs::write(ships.join("03-data.md"), "03.1 Ours.\n").unwrap();
        assert_eq!(Book::read(&at.places).statements(&["03.1"]), "03.1 Ours.");
        at.config("claude-skills/ai-rules/rules/03-data.md", DATA);
        let book = Book::read(&at.places);
        assert_eq!(book.areas.len(), 1);
        assert_eq!(
            book.statements(&["03.2"]),
            "03.2 Money is exact.\n  and stays so."
        );
    }
}
