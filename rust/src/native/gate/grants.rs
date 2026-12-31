//! What the person has allowed for longer than once. A session's grants are in its log; those for
//! a project are files outside it, each with an end.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::act::{Act, Kind};
use crate::model::logger::redact;
use crate::session::ask::{Ask, Grant, Scope, Verdict};
use crate::session::event::{Body, Event};

/// How long a grant for a project lasts.
const PROJECT_MS: u64 = 30 * 24 * 3600 * 1000;
const RUN: &str = "Run: ";
const OUTSIDE: &str = "Run outside the fence: ";
const CHANGE: &str = "Change ";
const FILES: &str = "Change files in ";
const USE: &str = "Use ";

/// Whether a file is one that decides what programs and agents may do: whoever changes it could
/// allow themselves the rest.
#[must_use]
pub fn is_guard(path: &Path) -> bool {
    let names: Vec<&str> = path.iter().filter_map(|n| n.to_str()).collect();
    names.windows(2).any(|two| match two {
        [".git", _] => true,
        [".claude", name] => *name == "hooks" || name.starts_with("settings"),
        [".cdeck", name] => Path::new(name).extension().is_some_and(|end| end == "toml"),
        _ => false,
    }) || names.last() == Some(&".mcp.json")
}

/// The command that `granted` is leave for, where it is leave for one command and nothing else.
#[must_use]
pub fn command_in(granted: &str) -> Option<&str> {
    let command = granted.strip_prefix(OUTSIDE);
    let command = command.or_else(|| granted.strip_prefix(RUN))?;
    let begins = |line: &str| {
        [RUN, OUTSIDE, CHANGE, USE]
            .iter()
            .any(|with| line.starts_with(with))
    };
    (!command.lines().skip(1).any(begins)).then_some(command)
}

/// What an act needs leave for, in words that say exactly what is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Need {
    Run(String),
    Outside(String),
    /// A file, and the folder that a longer grant covers.
    Change {
        path: PathBuf,
        folder: PathBuf,
    },
    /// A file that decides what may be done: leave for its folder is none for it.
    Guard(PathBuf),
    Use(String),
}

impl Need {
    /// `roots` are the folders a session works in.
    #[must_use]
    pub fn of(act: &Act, roots: &[PathBuf]) -> Self {
        match &act.kind {
            Kind::Run {
                command,
                outside: None,
            } => Self::Run(command.clone()),
            Kind::Run { command, .. } => Self::Outside(command.clone()),
            Kind::Write(path) if is_guard(path) => Self::Guard(path.clone()),
            Kind::Write(path) => {
                let within = roots.iter().filter(|r| path.starts_with(r));
                let widest = within.min_by_key(|r| r.as_os_str().len());
                let folder = widest.map_or_else(|| path.parent().unwrap_or(path), |r| r);
                Self::Change {
                    path: path.clone(),
                    folder: folder.to_owned(),
                }
            }
            Kind::Read(_) | Kind::Reach(_) | Kind::Other => Self::Use(act.tool.clone()),
        }
    }

    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Run(command) => format!("{RUN}{command}"),
            Self::Outside(command) => format!("{OUTSIDE}{command}"),
            Self::Change { folder, .. } => format!("{FILES}{}", folder.display()),
            Self::Guard(path) => format!("{CHANGE}{}", path.display()),
            Self::Use(tool) => format!("{USE}{tool}"),
        }
    }

    fn is_met_by(&self, granted: &str) -> bool {
        match self {
            Self::Change { path, .. } => granted
                .strip_prefix(FILES)
                .is_some_and(|folder| path.starts_with(folder)),
            other => other.words() == granted,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    root: PathBuf,
    what: String,
    until_ms: u64,
}

#[derive(Debug, Default)]
pub struct Grants {
    folder: PathBuf,
    root: PathBuf,
    held: Mutex<BTreeSet<String>>,
}

impl Grants {
    /// Those of the project at `root`, and those that this session's `events` hold.
    #[must_use]
    pub fn open(folder: PathBuf, root: &Path, events: &[Event]) -> Self {
        let mut held = BTreeSet::new();
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let kept = std::fs::read(entry.path()).unwrap_or_default();
            let Ok(kept) = serde_json::from_slice::<Kept>(&kept) else {
                continue;
            };
            if kept.until_ms < now() {
                let _ = std::fs::remove_file(entry.path());
            } else if kept.root == root {
                held.insert(kept.what);
            }
        }
        let mut asks: Vec<&Ask> = Vec::new();
        for event in events {
            match &event.body {
                Body::Asked(ask) => asks.push(ask),
                Body::Answered { ask, value, .. } => {
                    let verdict = asks.iter().find(|a| a.id == *ask).map(|a| a.verdict(value));
                    if let Some(Verdict::Allow(grant)) = verdict
                        && grant.scope == Scope::Session
                    {
                        held.insert(grant.what);
                    }
                }
                _ => {}
            }
        }
        Self {
            folder,
            root: root.to_owned(),
            held: Mutex::new(held),
        }
    }

    #[must_use]
    pub fn words(&self) -> Vec<String> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.iter().map(|what| redact(what)).collect()
    }

    #[must_use]
    pub fn hold(&self, need: &Need) -> bool {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.iter().any(|granted| need.is_met_by(granted))
    }

    /// The buttons for `needs`: one that covers more than this once is offered only where it
    /// covers all of them.
    #[must_use]
    pub fn offer(&self, needs: &[Need], for_longer: bool) -> Vec<Grant> {
        let mut words: Vec<String> = needs.iter().map(Need::words).collect();
        words.dedup();
        let mut offered = vec![Grant {
            label: "Allow once".to_owned(),
            what: words.join("\n"),
            scope: Scope::Once,
        }];
        let [what] = words.as_slice() else {
            return offered;
        };
        // What looks like a secret is not written into a file that lasts.
        if for_longer {
            offered.push(Grant {
                label: "Allow in this session".to_owned(),
                what: what.clone(),
                scope: Scope::Session,
            });
            if redact(what) == *what {
                offered.push(Grant {
                    label: "Allow in this project for 30 days".to_owned(),
                    what: what.clone(),
                    scope: Scope::Project {
                        root: self.root.to_string_lossy().into_owned(),
                        until_ms: Some(now() + PROJECT_MS),
                    },
                });
            }
        }
        offered
    }

    pub fn add(&self, grant: &Grant) {
        if grant.scope == Scope::Once {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.insert(grant.what.clone());
        drop(held);
        let Scope::Project { until_ms, .. } = grant.scope else {
            return;
        };
        let kept = Kept {
            root: self.root.clone(),
            what: grant.what.clone(),
            until_ms: until_ms.unwrap_or_else(|| now() + PROJECT_MS),
        };
        let name = super::mark([
            self.root.as_os_str().as_encoded_bytes(),
            kept.what.as_bytes(),
        ]);
        let path = self.folder.join(format!("{name}.json"));
        let bytes = serde_json::to_vec(&kept).unwrap_or_default();
        let written =
            std::fs::create_dir_all(&self.folder).and_then(|()| std::fs::write(path, bytes));
        if let Err(error) = written {
            tracing::warn!(%error, "a grant holds for this session only");
        }
    }
}

fn now() -> u64 {
    crate::model::time::now_ms().unsigned_abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_covers_what_it_names_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("grants");
        let root = Path::new("/work");
        let roots = [PathBuf::from("/work")];
        let change = |path: &str| Need::of(&Act::write(path), &roots);
        let run = |command: &str| Need::of(&Act::run(command, None), &roots);
        let grants = Grants::open(folder.clone(), root, &[]);
        let offered = grants.offer(&[change("/work/a"), change("/work/b/c")], true);
        assert_eq!(offered.len(), 3);
        grants.add(&offered[2]);
        // Another session of the project.
        let grants = Grants::open(folder.clone(), root, &[]);
        assert!(grants.hold(&change("/work/x")));
        assert!(!grants.hold(&change("/other/x")) && !grants.hold(&run("make")));
        assert!(!Grants::open(folder.clone(), Path::new("/b"), &[]).hold(&change("/work/x")));
        // One that has ended is gone.
        let file = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap();
        let mut kept: Kept = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        kept.until_ms = 1;
        std::fs::write(file.path(), serde_json::to_vec(&kept).unwrap()).unwrap();
        assert!(!Grants::open(folder.clone(), root, &[]).hold(&change("/work/x")));
        assert!(!file.path().exists());
        // Different things are allowed together only once, and so is what holds a secret.
        assert_eq!(grants.offer(&[run("make"), run("ls")], true).len(), 1);
        let secret = run("curl -H 'Authorization: Bearer sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa' x");
        assert_eq!(grants.offer(&[secret], true).len(), 2);
    }
}
