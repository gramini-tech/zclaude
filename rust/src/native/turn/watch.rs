//! What changes on the disk while a session works: the settings, and the files that a hook wants to hear
//! of. It is looked at before a request, so nothing polls.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

use super::Loop;
use crate::native::boot::instructions::Told;
use crate::native::boot::settings::{Level, files};
use crate::native::gate::hooks::{FILE, Heard, INSTRUCTED, SETTINGS};
use crate::session::event::Body;
use crate::session::log::LogError;
use crate::session::reading::TITLE;

/// How a file was when it was looked at; `None` when it was not there.
type Mark = Option<(SystemTime, u64)>;

/// The files that were looked at, each as it was then. One that a hook has named and that is still to
/// be looked at has nothing yet.
#[derive(Debug, Default)]
pub(super) struct Watch(BTreeMap<PathBuf, Option<Mark>>);

fn mark(path: &Path) -> Mark {
    let is = std::fs::metadata(path).ok()?;
    Some((is.modified().ok()?, is.len()))
}

fn looked_at(paths: BTreeSet<PathBuf>) -> Vec<(PathBuf, Mark)> {
    let look = |path: PathBuf| (path.clone(), mark(&path));
    paths.into_iter().map(look).collect()
}

/// How a file has changed between two looks at it.
fn how(was: Mark, now: Mark) -> Option<&'static str> {
    match (was, now) {
        (was, now) if was == now => None,
        (None, _) => Some("add"),
        (_, None) => Some("unlink"),
        _ => Some("change"),
    }
}

impl Watch {
    /// Watch what a hook names too.
    pub(super) fn too(&mut self, heard: &Heard) {
        let named = heard.own("watchPaths").and_then(Value::as_array);
        let named = named.into_iter().flatten().filter_map(Value::as_str);
        for path in named {
            self.0.entry(PathBuf::from(path)).or_default();
        }
    }

    /// Which of these files have changed since they were looked at last, and how. One that is new here
    /// is only looked at.
    fn changed(&mut self, looked: Vec<(PathBuf, Mark)>) -> Vec<(PathBuf, &'static str)> {
        let look = |(path, now): (PathBuf, Mark)| {
            let was = self.0.insert(path.clone(), Some(now)).flatten()?;
            Some((path, how(was, now)?))
        };
        looked.into_iter().filter_map(look).collect()
    }
}

/// Whose instructions a file holds, as hooks know it.
fn memory_type(path: &Path, config: &Path) -> &'static str {
    if path.starts_with(config) {
        "User"
    } else if path.ends_with("CLAUDE.local.md") {
        "Local"
    } else {
        "Project"
    }
}

impl Loop {
    /// Look at the files that count: changed settings are read again, and hooks hear of the files that
    /// they have named.
    pub(super) async fn looks_around(&mut self) {
        let settings = files(&self.boot.places);
        let laws = self.cx.gate.laws();
        let named = laws.hooks.names(FILE).into_iter();
        let mut paths: BTreeSet<PathBuf> = named.map(|name| self.cx.cwd.join(name)).collect();
        paths.extend(settings.iter().map(|(_, path)| path.clone()));
        paths.extend(self.watch.0.keys().cloned());
        let looked = self.cx.blocking(move |_| looked_at(paths)).await;
        for (path, how) in self.watch.changed(looked) {
            match settings.iter().find(|(_, file)| *file == path) {
                Some((level, _)) => self.settings_changed(*level, &path).await,
                None => self.file_changed(&path, how).await,
            }
        }
    }

    /// Changed settings are read again, unless a hook holds them back.
    async fn settings_changed(&self, level: Level, path: &Path) {
        let whose = level.source();
        let about = || json!({ "source": whose, "file_path": path });
        let heard = self.cx.gate.told(SETTINGS, whose, about, &self.cx).await;
        if !heard.denies() {
            self.cx.gate.outdate();
        }
    }

    async fn file_changed(&mut self, path: &Path, how: &str) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let about = || json!({ "file_path": path, "event": how });
        let heard = self.cx.gate.told(FILE, &name, about, &self.cx).await;
        self.watch.too(&heard);
        self.takes_variables().await;
    }

    /// Commands get the variables that hooks have left for them.
    pub(super) async fn takes_variables(&self) {
        let variables = self.cx.gate.laws().hooks.variables().await;
        self.cx.jobs.add_variables(variables);
    }

    /// Hooks hear which files of instructions the session goes by.
    pub(super) async fn instructed(&self, how: &str) {
        let why = if how == "compact" {
            how
        } else {
            "session_start"
        };
        for told in &self.boot.instructions.always {
            self.is_told(told, why).await;
        }
    }

    async fn is_told(&self, told: &Told, why: &str) {
        let kind = memory_type(&told.path, &self.boot.places.config);
        let about = || json!({ "file_path": told.path, "memory_type": kind, "load_reason": why });
        self.cx.gate.told(INSTRUCTED, why, about, &self.cx).await;
    }

    /// The name that a hook gives the session.
    pub(super) fn named_by(&self, heard: &Heard) -> Result<(), LogError> {
        let Some(title) = heard.word("sessionTitle") else {
            return Ok(());
        };
        let values = BTreeMap::from([(TITLE.to_owned(), json!(title))]);
        self.journal.append(Body::Set { values }).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_told_when_it_comes_changes_or_goes_and_not_when_it_is_new_here() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".envrc");
        let mut watch = Watch::default();
        let look = |watch: &mut Watch| {
            let changed = watch
                .changed(looked_at(BTreeSet::from([file.clone()])))
                .into_iter();
            changed.map(|(_, how)| how).next()
        };
        assert_eq!(look(&mut watch), None);
        std::fs::write(&file, "a").unwrap();
        assert_eq!(look(&mut watch), Some("add"));
        assert_eq!(look(&mut watch), None);
        std::fs::write(&file, "ab").unwrap();
        assert_eq!(look(&mut watch), Some("change"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(look(&mut watch), Some("unlink"));
    }
}
