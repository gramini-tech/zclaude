//! The folder that a session works in, as somebody looks it through: what lies where, what a file
//! holds, and what differs from the last commit. Nothing outside it is shown, and nothing written.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use super::super::{Sessions, projects};
use super::shown::Shown;
use crate::model::api::{ApiError, Reply};
use crate::model::spelling::real;
use crate::native::changed::Against;
use crate::native::undo::git;
use crate::session::ids::SessionId;
use crate::session::log;

/// How long git may take for a question about a whole folder.
const GIT: Duration = Duration::from_secs(20);

fn refused(at: &str) -> ApiError {
    ApiError::invalid(format!("{at:?} is not in the folder of this session."))
}

pub(super) fn not_there(at: &str) -> ApiError {
    ApiError::not_found(format!("There is no {at:?} in the folder of this session."))
}

/// The folder of a session.
pub(super) struct Root(pub(super) PathBuf);

impl Root {
    pub(super) fn of(cwd: &Path) -> Result<Self, ApiError> {
        let gone = |_| {
            let cwd = cwd.display();
            ApiError::not_found(format!("The folder {cwd} is not there any more."))
        };
        Ok(Self(real(cwd).map_err(gone)?))
    }

    /// Where `at` lies, with every link in it followed. `at` is written from the folder on.
    pub(super) fn place(&self, at: &str) -> Result<PathBuf, ApiError> {
        let path = Path::new(at);
        let is_plain = |part| matches!(part, Component::Normal(_) | Component::CurDir);
        if !path.components().all(is_plain) {
            return Err(refused(at));
        }
        let found = real(self.0.join(path));
        let found = found.map_err(|_| not_there(at))?;
        let is_in = found.starts_with(&self.0);
        is_in.then_some(found).ok_or_else(|| refused(at))
    }

    pub(super) fn file(&self, at: &str) -> Result<Shown, ApiError> {
        let path = self.place(at)?;
        let known = path.metadata().map_err(|_| not_there(at))?;
        if !known.is_file() {
            return Err(ApiError::invalid(format!("{at:?} is no file.")));
        }
        Shown::open(&path, &known).map_err(|error| {
            let why = format!("{at:?} could not be read: {error}");
            ApiError::invalid(why)
        })
    }

    /// The same file as the last commit has it.
    fn of_head(&self, at: &str) -> Result<Shown, ApiError> {
        let path = at.replace('\\', "/");
        let object = format!("HEAD:./{path}");
        let bytes = git(&self.0, &["cat-file", "--filters", &object], GIT);
        let bytes = bytes
            .ok_or_else(|| ApiError::not_found(format!("The last commit does not have {at:?}.")))?;
        Ok(Shown::held(bytes))
    }

    /// What differs from the last commit, by path from the folder on.
    fn changed(&self) -> Option<Vec<serde_json::Value>> {
        let above = git(&self.0, &["rev-parse", "--show-prefix"], GIT)?;
        let above = String::from_utf8_lossy(&above);
        let files = Against::read(&self.0, GIT)?.files;
        let files = files.iter().filter_map(|(path, git)| {
            let path = path.strip_prefix(above.trim_end())?;
            Some(json!({ "path": path, "git": git }))
        });
        Some(files.collect())
    }
}

impl Sessions {
    fn root(&self, id: &SessionId) -> Result<Root, ApiError> {
        let (opened, _) = log::ends(&log::dir_of(&self.home, id)?, 0)?;
        Root::of(&opened.cwd)
    }

    /// The folder for a terminal: the one named, else the session's, else the person's own.
    pub async fn folder_for(
        self: &std::sync::Arc<Self>,
        id: Option<SessionId>,
        named: Option<String>,
    ) -> Result<PathBuf, ApiError> {
        self.beside(move |all| match (named, id) {
            (None, Some(id)) => all.root(&id).map(|root| root.0),
            (named, _) => {
                let named = PathBuf::from(named.as_deref().unwrap_or("~"));
                projects::folder(&all.env, &named, None)
            }
        })
        .await
    }

    /// What lies in the folder `at` of the session's.
    pub(in crate::router::sessions) fn tree(&self, id: &SessionId, at: &str) -> Reply {
        Ok(json!({ "entries": self.root(id)?.tree(at)? }))
    }

    /// Every file that differs from the last commit; `git`: whether there is one to compare with.
    pub(in crate::router::sessions) fn changed(&self, id: &SessionId) -> Reply {
        let files = self.root(id)?.changed();
        Ok(json!({ "git": files.is_some(), "files": files.unwrap_or_default() }))
    }

    /// A file of the session's folder, as it is or as the last commit has it.
    pub(in crate::router::sessions) fn file(
        &self,
        id: &SessionId,
        at: &str,
        of_head: bool,
    ) -> Result<Shown, ApiError> {
        let root = self.root(id)?;
        if of_head {
            return root.of_head(at);
        }
        root.file(at)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{git_in, of};
    use super::*;
    #[test]
    fn what_differs_from_the_last_commit_is_told_from_the_folder_on() {
        let dir = tempfile::tempdir().unwrap();
        let (at, root) = of(&dir);
        assert!(root.changed().is_none(), "no repository");
        git_in(&at, &["init", "-q"]);
        git_in(&at, &["add", "."]);
        git_in(&at, &["commit", "-qm", "x"]);
        std::fs::write(at.join("src/Ähnlich und mehr/a b.rs"), "fn b() {}").unwrap();
        std::fs::write(at.join("src/new.rs"), "").unwrap();
        std::fs::remove_file(at.join("zed.txt")).unwrap();
        let told = |root: &Root| json!(root.changed().unwrap());
        let inner = Root::of(&at.join("src")).unwrap();
        let (new, other) = ("new.rs", "Ähnlich und mehr/a b.rs");
        let of_inner = json!([{ "path": new, "git": "?" }, { "path": other, "git": "M" }]);
        assert_eq!(told(&inner), of_inner);
        let of_all = json!([
            { "path": format!("src/{new}"), "git": "?" },
            { "path": format!("src/{other}"), "git": "M" },
            { "path": "zed.txt", "git": "D" },
        ]);
        assert_eq!(told(&root), of_all);
        assert!(inner.of_head("Ähnlich und mehr/a b.rs").is_ok());
        assert!(inner.of_head("new.rs").is_err());
    }

    #[test]
    fn the_tag_of_a_file_changes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (at, root) = of(&dir);
        let first = root.file("zed.txt").unwrap().tag;
        std::fs::write(at.join("zed.txt"), "another").unwrap();
        assert_ne!(root.file("zed.txt").unwrap().tag, first);
    }
}
