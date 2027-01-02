//! The other end: work that came from another machine, laid out in the folder of the same project.

use std::path::{Path, PathBuf};

use super::{Bundled, CAME, LEFT, Tree};
use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::spelling::real;
use crate::router::sessions::projects;
use crate::session::ground::{Origin, beside};
use crate::session::ids::SessionId;

/// Work that came, and where it goes.
pub struct Goes<'a> {
    pub work: &'a Bundled,
    /// The file with its commits.
    pub file: Option<&'a Path>,
    /// The project's folder here, and what it is fetched from.
    pub root: &'a Path,
    pub from: Option<&'a Origin>,
    /// The session that it is for.
    pub id: &'a SessionId,
}

impl Bundled {
    /// The branch by its whole name.
    fn place(&self) -> Option<String> {
        let name = self.branch.as_ref()?;
        Some(format!("refs/heads/{name}"))
    }
}

impl Tree {
    fn has(&self, name: &str) -> bool {
        self.says(&["rev-parse", "--verify", "--quiet", name])
            .is_some()
    }

    /// Whether `old` is among what came before `new`.
    fn is_before(&self, old: &str, new: &str) -> bool {
        self.git(&["merge-base", "--is-ancestor", old, new]).is_ok()
    }

    /// Get the commits from the file, and what they stand on from the remote where that is missing.
    fn fetches(&self, goes: &Goes<'_>) -> Result<(), ApiError> {
        let file = goes.file.map(Path::to_string_lossy);
        let both = format!("+{LEFT}:{CAME}");
        let takes = || match &file {
            Some(file) => self.git(&["fetch", "--quiet", "--no-tags", file, &both]),
            None => self.git(&["update-ref", CAME, &goes.work.all]),
        };
        if takes().is_err() {
            self.git(&["fetch", "--quiet", "origin"])?;
            takes()?;
        }
        Ok(())
    }

    /// Whether the folder is as it was when its work went elsewhere.
    fn is_as_it_left(&self, list: &Path) -> bool {
        let left = self.says(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{LEFT}^{{tree}}"),
        ]);
        left.is_some() && self.snapshot(list).ok() == left && self.is_before("HEAD", LEFT)
    }

    /// Whether the work can lie here without anything getting lost: all that is here is committed, or has
    /// come back with it, and the branch holds nothing else.
    fn fits(&self, work: &Bundled, list: &Path) -> bool {
        let is_clean = || self.git(&["status", "--porcelain"]) == Ok(String::new());
        let is_free = work.place().is_none_or(|branch| self.is_free(&branch));
        is_free && (is_clean() || self.is_as_it_left(list))
    }

    /// Whether `branch` can be set to what came: nothing in it was made since the work left, and no
    /// other folder has it open.
    fn is_free(&self, branch: &str) -> bool {
        let open = self.says(&["for-each-ref", "--format=%(worktreepath)", branch]);
        let is_open = open.is_some_and(|at| real(at).ok() != real(&self.at).ok());
        let has_come = || [CAME, LEFT].iter().any(|new| self.is_before(branch, new));
        !self.has(branch) || (!is_open && has_come())
    }

    /// Lay it out: the files, then the branch, then what was not committed as not committed.
    fn lays(&self, work: &Bundled, list: &Path) -> Result<(), ApiError> {
        if self.is_as_it_left(list) {
            // So that what is not committed here counts as known, and goes where it is gone there.
            self.git(&["read-tree", LEFT])?;
        }
        self.git(&["read-tree", "-u", "--reset", CAME])?;
        self.takes_apart(work)?;
        self.follows(work);
        Ok(())
    }

    /// The branch is where it was, and what differs from its last commit lies there uncommitted.
    fn takes_apart(&self, work: &Bundled) -> Result<(), ApiError> {
        if let Some(branch) = work.place() {
            self.git(&["symbolic-ref", "HEAD", &branch])?;
        }
        let Some(head) = &work.head else {
            return self.git(&["read-tree", "--empty"]).map(drop);
        };
        let place = work.place();
        let to: &[&str] = match &place {
            Some(branch) => &[branch],
            None => &["--no-deref", "HEAD"],
        };
        self.git(&[&["update-ref"], to, &[head]].concat())?;
        self.git(&["reset", "--quiet"]).map(drop)
    }

    /// Have the branch know the remote's of the same name.
    fn follows(&self, work: &Bundled) {
        let same = work.branch.as_ref().map(|name| format!("origin/{name}"));
        if let Some(same) = same.filter(|same| self.has(&format!("refs/remotes/{same}"))) {
            let _ = self.git(&["branch", "--quiet", "--set-upstream-to", &same]);
        }
    }
}

/// Whether what lies at `root` is the project that the work belongs to.
fn is_same(tree: &Tree, goes: &Goes<'_>) -> bool {
    let here = projects::origin_of(&tree.at).map(|from| from.key());
    match (goes.from, &goes.work.head) {
        (Some(from), _) => here == Some(from.key()),
        (None, Some(head)) => here.is_none() && tree.has(&format!("{head}^{{commit}}")),
        (None, None) => false,
    }
}

/// A folder for it that is not there yet.
fn made(env: &Env, at: &Path, goes: &Goes<'_>) -> Result<Tree, ApiError> {
    if let Some(from) = goes.from {
        projects::clone(&from.anywhere(), at, env)?;
        return Ok(Tree::at(env, at));
    }
    std::fs::create_dir_all(at)?;
    let tree = Tree::at(env, at);
    tree.git(&["init", "--quiet"])?;
    Ok(tree)
}

/// Where it lies now.
pub struct Lies {
    pub at: PathBuf,
    /// The folder was made for it.
    pub is_new: bool,
}

/// Try the folder `at`; `None` where it cannot lie there without anything getting lost.
fn lay_in(
    env: &Env,
    goes: &Goes<'_>,
    at: &Path,
    (is_busy, list): (&dyn Fn(&Path) -> bool, &Path),
) -> Result<Option<Lies>, ApiError> {
    let lies = |is_new| Lies {
        at: at.to_owned(),
        is_new,
    };
    if at.exists() {
        let tree = Tree::at(env, at);
        if is_busy(at) || !is_same(&tree, goes) {
            return Ok(None);
        }
        tree.fetches(goes)?;
        let laid = tree
            .fits(goes.work, list)
            .then(|| tree.lays(goes.work, list));
        return Ok(laid.transpose()?.map(|()| lies(false)));
    }
    let tree = made(env, at, goes)?;
    let laid = tree.fetches(goes).and_then(|()| tree.lays(goes.work, list));
    if laid.is_err() {
        let _ = std::fs::remove_dir_all(at);
    }
    laid.map(|()| Some(lies(true)))
}

/// Lay it out in the project's folder, or in one beside it where that has work of its own. `is_busy`:
/// whether somebody works in a folder. `list`: where a list of files is made on the way.
pub fn lay(
    env: &Env,
    goes: &Goes<'_>,
    is_busy: &dyn Fn(&Path) -> bool,
    list: &Path,
) -> Result<Lies, ApiError> {
    for at in [goes.root.to_owned(), beside(goes.root, goes.id)] {
        if let Some(lies) = lay_in(env, goes, &at, (is_busy, list))? {
            return Ok(lies);
        }
    }
    let root = goes.root.display();
    Err(ApiError::conflict(format!(
        "{root} has work of its own, and the folder beside it too."
    )))
}
