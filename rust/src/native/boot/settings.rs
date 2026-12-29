//! The settings files that Claude Code reads, in their order. A later one wins; what a project
//! brings along counts only where the person trusts it.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::Places;
use crate::model::effort::Effort;
use crate::session::event::Fault;

/// Who wrote a settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// The person, for everything.
    Person,
    /// The project: whoever could commit to it.
    Project,
    /// The person, for this project.
    Local,
    /// The person, for this session.
    Session,
    /// Whoever looks after this machine.
    Managed,
}

impl Level {
    /// Whose the file is, as hooks know it.
    #[must_use]
    pub const fn source(self) -> &'static str {
        if matches!(self, Self::Person) {
            "user_settings"
        } else if matches!(self, Self::Project) {
            "project_settings"
        } else if matches!(self, Self::Managed) {
            "policy_settings"
        } else {
            "local_settings"
        }
    }

    /// Whether nobody but the person, or who looks after their machine, can have written it.
    #[must_use]
    pub const fn is_persons(self) -> bool {
        !matches!(self, Self::Project | Self::Local)
    }
}

/// Where whoever looks after a machine puts what holds for everybody on it.
#[must_use]
pub fn managed() -> &'static Path {
    Path::new(if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else {
        "/etc/claude-code"
    })
}

/// The files of the machine, the strongest last.
fn of_the_machine(folder: &Path) -> Vec<PathBuf> {
    let more = std::fs::read_dir(folder.join("managed-settings.d"));
    let more = more
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    let mut more: Vec<PathBuf> = more
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .collect();
    more.sort();
    more.insert(0, folder.join("managed-settings.json"));
    more
}

/// Where they are, weakest first.
#[must_use]
pub fn files(at: &Places) -> Vec<(Level, PathBuf)> {
    let folder = at.root.join(".claude");
    let mut all = vec![
        (Level::Person, at.config.join("settings.json")),
        (Level::Project, folder.join("settings.json")),
        (Level::Local, folder.join("settings.local.json")),
    ];
    // Started in the home folder, the project's file is the person's own.
    all.dedup_by(|one, before| one.1 == before.1);
    let machines = of_the_machine(managed()).into_iter();
    all.extend(machines.map(|path| (Level::Managed, path)));
    all
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub level: Level,
    pub path: PathBuf,
    pub value: Value,
}

/// What is in one of them, where it is there.
fn layer((level, path): (Level, PathBuf)) -> Result<Option<Layer>, Fault> {
    let value = json_file(&path)?;
    Ok(value.map(|value| Layer { level, path, value }))
}

/// All of them, weakest first.
fn layers(at: &Places) -> Result<Vec<Layer>, Fault> {
    let read: Result<Vec<Option<Layer>>, Fault> = files(at).into_iter().map(layer).collect();
    let given = at.given.clone().map(|value| Layer {
        level: Level::Session,
        path: at.cwd.clone(),
        value,
    });
    let mut all: Vec<Layer> = read?.into_iter().flatten().chain(given).collect();
    all.sort_by_key(|layer| layer.level);
    Ok(all)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    /// Weakest first.
    pub layers: Vec<Layer>,
    /// Whether what the project brings along may run and set things.
    pub trusted: bool,
}

impl Settings {
    /// The person's own value at `pointer`, for what no project may set.
    #[must_use]
    pub fn persons(&self, pointer: &str) -> Option<&Value> {
        let own = self.layers.iter().rev().filter(|l| l.level.is_persons());
        own.into_iter()
            .find_map(|layer| layer.value.pointer(pointer))
    }

    /// Whether another model may go on where a model's safeguards flag a request.
    #[must_use]
    pub fn switches(&self) -> bool {
        self.persons("/switchModelsOnFlag") != Some(&Value::Bool(false))
    }

    #[must_use]
    pub fn is_on(&self, pointer: &str) -> bool {
        self.get(pointer) == Some(&Value::Bool(true))
    }
}

impl Settings {
    /// A file that is not JSON stops the start: its hooks are guards, and running without them
    /// would be silent.
    pub fn read(at: &Places) -> Result<Self, Fault> {
        Ok(Self {
            layers: layers(at)?,
            trusted: at.is_trusted(),
        })
    }

    /// The layers whose word counts for something that could do harm.
    pub fn counted(&self) -> impl DoubleEndedIterator<Item = &Layer> {
        self.layers
            .iter()
            .filter(|l| self.trusted || l.level.is_persons())
    }

    /// The strongest value at `pointer`.
    #[must_use]
    pub fn get(&self, pointer: &str) -> Option<&Value> {
        self.counted().rev().find_map(|l| l.value.pointer(pointer))
    }

    /// The table at `pointer`, put together from all of them.
    #[must_use]
    pub fn table(&self, pointer: &str) -> Vec<(String, Value)> {
        let mut table = serde_json::Map::new();
        for layer in self.counted() {
            let entries = layer.value.pointer(pointer).and_then(Value::as_object);
            for (key, value) in entries.into_iter().flatten() {
                table.insert(key.clone(), value.clone());
            }
        }
        table.into_iter().collect()
    }

    /// The names in the list at `pointer`, of all of them.
    #[must_use]
    pub fn names(&self, pointer: &str) -> Vec<String> {
        self.counted()
            .filter_map(|l| l.value.pointer(pointer)?.as_array())
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }

    /// The variables that commands get.
    #[must_use]
    pub fn env(&self) -> Vec<(String, String)> {
        self.table("/env")
            .into_iter()
            .filter_map(|(key, value)| {
                let text = match value {
                    Value::String(text) => text,
                    Value::Number(_) | Value::Bool(_) => value.to_string(),
                    _ => return None,
                };
                Some((key, text))
            })
            .collect()
    }

    /// How hard the person wants models to think.
    #[must_use]
    pub fn effort(&self) -> Option<Effort> {
        Effort::parse(self.get("/effortLevel")?.as_str()?)
    }

    /// How long a reply may be, when the person has said so.
    #[must_use]
    pub fn reply(&self) -> Option<u64> {
        let (_, said) = self
            .env()
            .into_iter()
            .find(|(name, _)| name == "CLAUDE_CODE_MAX_OUTPUT_TOKENS")?;
        said.trim().parse().ok().filter(|n| *n > 0)
    }

    /// Where a window of `model` is to be rolled, when the person has said so.
    #[must_use]
    pub fn compact_at(&self, model: &str) -> Option<u64> {
        let of_model = self
            .table("/modelSettings")
            .into_iter()
            .find_map(|(name, v)| {
                is_model(model, &name).then(|| v.get("autoCompactWindow")?.as_u64())?
            });
        of_model.or_else(|| self.get("/autoCompactWindow")?.as_u64())
    }
}

/// Whether `id` is the model `name`, perhaps with a date or a qualifier in brackets. A longer
/// version is another model.
fn is_model(id: &str, name: &str) -> bool {
    let rest = id.strip_prefix(name);
    let is_date = |rest: &str| {
        let date = rest.strip_prefix('-').unwrap_or_default();
        date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit())
    };
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('[') || is_date(rest))
}

/// A JSON file, comments allowed; `None` when there is none.
pub fn json_file(path: &Path) -> Result<Option<Value>, Fault> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Fault::new(format!("{}: {error}", path.display()))),
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str(&text) {
        Ok(value) => Ok(Some(value)),
        Err(error) => crate::model::jsonc::parse(&text).map(Some).ok_or_else(|| {
            Fault::new(format!(
                "{} is not valid JSON, line {}: {error}",
                path.display(),
                error.line()
            ))
            .with_next("Its settings and hooks count, so nothing runs without them. Correct the file, then say it again.")
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_longer_version_is_another_model() {
        let name = "claude-opus-5";
        for id in [name, "claude-opus-5-20260801", "claude-opus-5[1m]"] {
            assert!(is_model(id, name), "{id}");
        }
        for id in ["claude-opus-5-6", "claude-opus-55", "claude-sonnet-5"] {
            assert!(!is_model(id, name), "{id}");
        }
    }
}
