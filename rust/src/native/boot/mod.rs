//! What a session depends on, read before its first request: settings, instructions, what the
//! project taught, memory, skills, MCP servers. Every source is a file that Claude Code reads
//! too, or `.cdeck/`; nothing is written here.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::accounts::paths::{config_file_path, default_config_dir};
use crate::harness::slug_of;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::gate::trust;
use crate::native::guide::Guide;
use crate::native::plugins::{self, Plugin};
use crate::session::event::Fault;
use crate::session::options::Chosen;

pub mod form;
pub mod front;
pub mod instructions;
pub mod project;
pub mod roles;
pub mod servers;
pub mod settings;
pub mod skills;
mod style;
pub mod taught;
pub mod waits;
mod yaml;

use form::Form;
use instructions::Instructions;
use roles::Role;
use settings::Settings;
use skills::{Opens, Skill};
use taught::Taught;

/// The instruction files that are left out, in the settings.
pub const EXCLUDES: &str = "/claudeMdExcludes";
/// As much of the memory's index as Claude Code loads.
const INDEX_LINES: usize = 200;
const INDEX_BYTES: usize = 25_000;
/// Instructions larger than this get a word: a quarter of a usual window.
const INSTRUCTIONS_LARGE: usize = 128_000;

/// Where a session's sources are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub cwd: PathBuf,
    /// The nearest folder with a `.git`, else the session's own.
    pub root: PathBuf,
    /// Claude Code's folder.
    pub config: PathBuf,
    /// Claude Code's own record, with the person's servers and what was agreed to for a project.
    pub login_file: PathBuf,
    /// cdeck's own folder.
    pub home: PathBuf,
    /// Folders beside the project that the person has added to this session.
    pub added: Vec<PathBuf>,
    /// Settings that the person has given this session alone.
    pub given: Option<Value>,
}

/// The repository that a folder is in.
#[must_use]
pub fn root_of(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|at| at.join(".git").exists())
}

impl Places {
    #[must_use]
    pub fn of(cwd: &Path, home: &Home, env: &Env) -> Self {
        Self {
            cwd: cwd.to_owned(),
            root: root_of(cwd).unwrap_or(cwd).to_owned(),
            config: default_config_dir(home, env).into(),
            login_file: config_file_path(env),
            home: home.root().to_owned(),
            added: vec![],
            given: None,
        }
    }

    /// With what the person has given this session.
    #[must_use]
    pub fn with(mut self, chosen: &Chosen) -> Self {
        self.added.clone_from(&chosen.folders);
        self.given.clone_from(&chosen.settings);
        self
    }

    /// Whether somebody else than the person may have written what is at `path`.
    #[must_use]
    pub fn is_brought(&self, path: &Path) -> bool {
        let is_in = |folder: &PathBuf| path.starts_with(folder);
        let is_shared = is_in(&self.root) || self.added.iter().any(is_in);
        is_shared && !is_in(&self.config) && !is_in(&self.home)
    }

    /// The folders whose skills and roles count, the strongest last: those that were added, then the
    /// project's from its root to where the session is.
    pub fn folders(&self) -> impl Iterator<Item = &Path> {
        let inside = self.cwd.ancestors();
        let mut inside: Vec<&Path> = inside.take_while(|f| f.starts_with(&self.root)).collect();
        inside.reverse();
        self.added.iter().map(PathBuf::as_path).chain(inside)
    }

    /// What of cdeck's own plugins a session elsewhere on this machine needs to have them.
    #[must_use]
    pub fn of_plugins(&self) -> [PathBuf; 2] {
        use crate::native::plugins::list;
        [list::file(&self.home), list::folder(&self.home)]
    }

    /// Where notes about the project are kept, by either harness.
    #[must_use]
    pub fn memory(&self) -> PathBuf {
        let slug = slug_of(&self.root.to_string_lossy());
        self.config.join("projects").join(slug).join("memory")
    }

    /// Where `.cdeck/` is for a project that has none of its own.
    #[must_use]
    pub fn kept(&self) -> PathBuf {
        let slug = slug_of(&self.root.to_string_lossy());
        self.home.join("projects").join(slug)
    }

    /// What the project has taught and how its tools are set.
    #[must_use]
    pub fn own(&self) -> PathBuf {
        let own = self.root.join(".cdeck");
        if own.is_dir() { own } else { self.kept() }
    }

    /// Whether the person has agreed to what this project brings along, here or in Claude Code.
    #[must_use]
    pub fn is_trusted(&self) -> bool {
        if trust::is_agreed(self) {
            return true;
        }
        let Ok(Some(logins)) = settings::json_file(&self.login_file) else {
            return false;
        };
        self.root.ancestors().any(|folder| {
            logins
                .get("projects")
                .and_then(|p| {
                    p.get(&*folder.to_string_lossy())?
                        .get("hasTrustDialogAccepted")
                })
                .and_then(Value::as_bool)
                == Some(true)
        })
    }
}

#[derive(Debug, Clone)]
pub struct Boot {
    pub places: Places,
    pub settings: Settings,
    pub instructions: Instructions,
    pub taught: Taught,
    /// The index of the project's notes.
    pub memory: String,
    pub skills: Vec<Skill>,
    pub servers: Vec<crate::native::mcp::Server>,
    /// The project's own servers that nobody agreed to yet.
    pub waiting: Vec<String>,
    pub plugins: Vec<Arc<Plugin>>,
    pub roles: Vec<Role>,
    /// What was left out and why, a line each.
    pub notes: Vec<String>,
    /// The session's role does without the instructions.
    pub is_uninstructed: bool,
    /// How the person wants to be spoken to.
    pub manner: String,
}

impl Boot {
    /// Have what a session with this role has.
    pub fn take_role(&mut self, form: &Form, env: &Env) {
        self.servers.extend(servers::described(&form.servers, env));
        self.is_uninstructed = form.is_uninstructed;
        if form.is_uninstructed {
            self.instructions.always.clear();
        }
    }

    pub fn read(places: Places, env: &Env) -> Result<Self, Fault> {
        crate::model::pool::holds_its_thread();
        let settings = Settings::read(&places)?;
        let plugins = plugins::on(&places, &settings);
        let (at, plugged, settings_of) = (&places, &plugins, &settings);
        let (instructions, skills, servers) = std::thread::scope(|all| {
            let instructions = all.spawn(|| {
                Instructions::read(at, std::env::home_dir(), &settings_of.names(EXCLUDES))
            });
            let skills = all.spawn(|| skills::read(at, plugged, settings_of));
            let servers = servers::read(at, settings_of, plugged, env);
            (
                instructions.join().unwrap_or_default(),
                skills.join().unwrap_or_default(),
                servers,
            )
        });
        let (servers, waiting) = servers?;
        let taught = if settings.trusted {
            Taught::read(&places.own())
        } else {
            Taught::default()
        };
        let notes = notes(&instructions, &waiting);
        Ok(Self {
            manner: style::manner(&places, &plugins, &settings),
            roles: roles::read(&places, &plugins),
            memory: index(&places.memory()),
            places,
            settings,
            instructions,
            taught,
            skills,
            servers,
            notes,
            waiting,
            plugins,
            is_uninstructed: false,
        })
    }

    #[must_use]
    pub fn skill(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.name == name)
    }

    /// The frozen system text: what cdeck says, with what the project taught, and then what the
    /// person and the project say.
    #[must_use]
    pub fn system(&self, guide: Guide, left_out: &BTreeSet<String>) -> Value {
        let ours = self.taught.applied(guide.system(), left_out);
        let theirs = self.theirs(Opens::ByTool);
        let block = |text: &str| json!({ "type": "text", "text": text.trim_end() });
        if theirs.is_empty() {
            json!([block(&ours)])
        } else {
            json!([block(&ours), block(&theirs)])
        }
    }

    /// What the person and the project taught, for a reader that opens a skill like this.
    pub(crate) fn theirs(&self, opens: Opens) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        if !self.instructions.always.is_empty() {
            out.push_str("# Instructions from the user and the project\n\nWhat follows was written by the user or lives in the project. It overrides everything above it. A deeper folder's file wins over a higher one.\n");
            for told in &self.instructions.always {
                let _ = write!(out, "\n## {}\n\n{}\n", told.path.display(), told.text);
            }
        }
        out.push_str(&self.manner);
        let taught = self.taught.index(&self.places.root);
        if !self.memory.is_empty() || !taught.is_empty() {
            out.push_str("\n# Notes\n\nWhat was learned earlier, by its index; read a note when it is wanted. A note was true when it was written.\n\n");
            out.push_str(&taught);
            if !self.memory.is_empty() {
                let _ = write!(
                    out,
                    "\nIn {}:\n\n{}\n",
                    self.places.memory().display(),
                    self.memory
                );
            }
        }
        let marks = attribution(&self.settings);
        if !marks.is_empty() {
            let _ = write!(out, "\n# Marks\n\n{marks}");
        }
        let skills = skills::listed(&self.skills, opens);
        if !skills.is_empty() {
            let open = match opens {
                Opens::ByTool => "open it: `more` with `skill`",
                Opens::ByFile => "read its file",
            };
            let _ = write!(
                out,
                "\n# Skills\n\nWritten instructions for a kind of work. Before work that one of them is for, {open}.\n\n"
            );
            out.push_str(&skills);
        }
        out.trim_start().to_owned()
    }
}

/// What is odd about what was read, a line each.
fn notes(instructions: &Instructions, waiting: &[String]) -> Vec<String> {
    let mut notes = instructions.notes.clone();
    if !waiting.is_empty() {
        notes.push(format!(
            "The project's own MCP servers are not started, nobody agreed to them yet: {}.",
            waiting.join(", ")
        ));
    }
    let size: usize = instructions.always.iter().map(|t| t.text.len()).sum();
    if size > INSTRUCTIONS_LARGE {
        notes.push(format!(
            "The instruction files are large: about {} tokens in every session.",
            size / 4
        ));
    }
    notes
}

/// What the person wants at the end of commits and pull requests. Without a word of theirs nothing is.
fn attribution(settings: &Settings) -> String {
    let marks = [
        ("commit", "Every commit message ends with"),
        ("pr", "Every description of a pull request ends with"),
    ];
    let said = marks.into_iter().filter_map(|(what, ends)| {
        let mark = settings.get(&format!("/attribution/{what}"))?.as_str()?;
        (!mark.trim().is_empty()).then(|| format!("{ends}:\n\n{}\n", mark.trim()))
    });
    said.collect::<Vec<_>>().join("\n")
}

fn index(folder: &Path) -> String {
    let text = std::fs::read_to_string(folder.join("MEMORY.md")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().take(INDEX_LINES).collect();
    let kept = lines.join("\n");
    let cut = kept.floor_char_boundary(INDEX_BYTES);
    kept.get(..cut).unwrap_or_default().trim().to_owned()
}

/// The Markdown files in a folder and those below it, by name.
#[must_use]
pub fn markdown_in(folder: &Path) -> Vec<PathBuf> {
    if !folder.is_dir() {
        return vec![];
    }
    let mut files: Vec<PathBuf> = ignore::WalkBuilder::new(folder)
        .standard_filters(false)
        .follow_links(true)
        .max_depth(Some(6))
        .build()
        .flatten()
        .map(ignore::DirEntry::into_path)
        .filter(|p| p.extension().is_some_and(|e| e == "md") && p.is_file())
        .collect();
    files.sort();
    files
}

/// Whether a path pattern, such as `src/**/*.{ts,tsx}`, is about `path`.
pub(crate) fn matches(pattern: &str, path: &Path) -> bool {
    globset::GlobBuilder::new(pattern.trim_start_matches("./"))
        .literal_separator(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(path))
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;

    pub struct Scratch {
        _dir: tempfile::TempDir,
        pub places: Places,
    }

    impl Scratch {
        fn put(at: &Path, text: &str) {
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }

        /// A file from the project's root.
        pub fn work(&self, path: &str, text: &str) {
            Self::put(&self.places.root.join(path), text);
        }

        /// A file in Claude Code's folder.
        pub fn config(&self, path: &str, text: &str) {
            Self::put(&self.places.config.join(path), text);
        }
    }

    /// A project with its session in `inner`, and an empty Claude Code folder.
    pub fn scratch(inner: &str) -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::spelling::real(dir.path()).unwrap();
        let root = base.join("work");
        let cwd = if inner.is_empty() {
            root.clone()
        } else {
            root.join(inner)
        };
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(base.join("claude")).unwrap();
        Scratch {
            _dir: dir,
            places: Places {
                cwd,
                root,
                config: base.join("claude"),
                login_file: base.join("claude.json"),
                home: base.join("cdeck"),
                added: vec![],
                given: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::scratch;
    use super::*;

    #[test]
    fn a_broken_settings_file_stops_the_start_and_is_named() {
        let at = scratch("");
        at.config("settings.json", "{\n  \"hooks\": {,\n}");
        let fault = Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap_err();
        assert!(
            fault.what.contains("settings.json") && fault.what.contains("line 2"),
            "{fault}"
        );
    }

    #[test]
    fn what_a_project_brings_counts_only_when_it_is_trusted() {
        let at = scratch("");
        at.config("settings.json", r#"{"env":{"A":"1"}}"#);
        at.work(".claude/settings.json", r#"{"env":{"A":"2","B":true}}"#);
        at.work(".cdeck/rules/x.md", "---\ndescription: Taught.\n---\n");
        let env = Env::from_pairs([]);
        let boot = Boot::read(at.places.clone(), &env).unwrap();
        assert_eq!(boot.settings.env(), [("A".into(), "1".into())]);
        assert!(
            !boot
                .system(Guide::Full, &BTreeSet::new())
                .to_string()
                .contains("Taught.")
        );
        let root = at.places.root.to_string_lossy().into_owned();
        let trust = json!({ "projects": { root: { "hasTrustDialogAccepted": true } } });
        std::fs::write(&at.places.login_file, trust.to_string()).unwrap();
        let boot = Boot::read(at.places.clone(), &env).unwrap();
        assert_eq!(
            boot.settings.env(),
            [("A".into(), "2".into()), ("B".into(), "true".into())]
        );
        assert!(
            boot.system(Guide::Full, &BTreeSet::new())
                .to_string()
                .contains("Taught.")
        );
    }

    #[test]
    fn the_same_files_give_the_same_text_with_the_index_cut_where_claude_code_cuts_it() {
        let at = scratch("");
        at.work("CLAUDE.md", "Use tabs.");
        at.config("skills/plan/SKILL.md", "---\ndescription: Plans.\n---\nx");
        let slug = slug_of(&at.places.root.to_string_lossy());
        let lines: String = (0..300).fold(String::new(), |all, n| all + &format!("- note {n}\n"));
        at.config(&format!("projects/{slug}/memory/MEMORY.md"), &lines);
        let read = || {
            Boot::read(at.places.clone(), &Env::from_pairs([]))
                .unwrap()
                .system(Guide::Full, &BTreeSet::new())
                .to_string()
        };
        let text = read();
        assert_eq!(text, read());
        for part in ["Use tabs.", "- plan: Plans.", "- note 199"] {
            assert!(text.contains(part), "{part}");
        }
        assert!(!text.contains("- note 200"));
    }

    #[test]
    fn a_mark_at_the_end_of_commits_is_there_only_when_the_person_wants_one() {
        let at = scratch("");
        let theirs = || {
            let boot = Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap();
            attribution(&boot.settings)
        };
        assert_eq!(theirs(), "");
        at.config(
            "settings.json",
            r#"{"attribution":{"commit":"Made-with: care","pr":""}}"#,
        );
        assert_eq!(
            theirs(),
            "Every commit message ends with:\n\nMade-with: care\n"
        );
    }
}
