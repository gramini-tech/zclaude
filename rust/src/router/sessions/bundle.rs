//! The work of one folder on its way to another machine: the commits that its remote does not have, and
//! one more with what is not committed, made with a list of its own so that the folder stays untouched.
//! There the last one is taken apart again, and the changes lie in the folder as they did here.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

mod lay;
#[cfg(test)]
mod tests;

pub use self::lay::{Goes, Lies, lay};
use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::proc::run;
use crate::native::{fetched, shell_env};

/// The work as it left this folder. Stays there, so that the folder is known when the work comes back.
const LEFT: &str = "refs/cdeck/left";
/// The work as it came.
const CAME: &str = "refs/cdeck/came";
/// What the commits lie in on their way.
pub const FILE: &str = "work.bundle";
const TAKES: Duration = Duration::from_mins(30);
/// How long the remote may take to say which branches it has.
const ASK: Duration = Duration::from_secs(20);
/// Who makes the commit that nobody gets to see.
const WHO: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "cdeck"),
    ("GIT_AUTHOR_EMAIL", "cdeck@localhost"),
    ("GIT_COMMITTER_NAME", "cdeck"),
    ("GIT_COMMITTER_EMAIL", "cdeck@localhost"),
];
/// What git keeps while one of its own steps is not finished.
const UNFINISHED: [&str; 5] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
];
/// So many of what stays behind are named.
const NAMED: usize = 5;

/// What the other machine has to know of it, beside the file with the commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundled {
    pub branch: Option<String>,
    /// The last commit; none in a repository without one.
    pub head: Option<String>,
    /// That commit with everything that was not committed.
    pub all: String,
}

/// A folder's work, ready to go.
pub struct Packed {
    pub work: Bundled,
    /// None where the remote has all of it.
    pub file: Option<PathBuf>,
    /// What git ignores, and stays.
    pub stays: Option<String>,
}

/// Copy git's list of files with its time. By that git sees which of them it cannot be sure of, as one that
/// was written again in the same moment; a copy made on Linux would have a time of its own.
fn is_copied(own: &Path, to: &Path) -> std::io::Result<()> {
    let since = own.metadata()?.modified()?;
    std::fs::copy(own, to)?;
    let to = std::fs::File::options().write(true).open(to)?;
    to.set_modified(since)
}

/// A repository, and git as the person has it.
struct Tree {
    vars: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    at: PathBuf,
}

impl Tree {
    fn at(env: &Env, at: &Path) -> Self {
        Self {
            vars: shell_env::whole_held(env),
            at: at.to_owned(),
        }
    }

    /// `more`: variables beside the person's.
    fn with(
        &self,
        more: &[(&str, &Path)],
        args: &[&str],
        limit: Duration,
    ) -> Result<String, ApiError> {
        let mut git = fetched::git(self.vars.clone());
        // Nothing that the repository sets up runs, but for what turns a file into what git keeps.
        git.args(["-c", "core.hooksPath=/dev/null"]).args(args);
        git.current_dir(&self.at).envs(WHO);
        git.envs(more.iter().copied());
        let ran = run(&mut git, None, limit)?;
        let why = || {
            let what = args.first().copied().unwrap_or_default();
            let why = crate::model::logger::redact(&ran.text());
            ApiError::invalid(format!("git {what} in {}: {why}", self.at.display()))
        };
        let said = ran.ok.then(|| ran.stdout.trim().to_owned());
        said.ok_or_else(why)
    }

    fn git(&self, args: &[&str]) -> Result<String, ApiError> {
        self.with(&[], args, TAKES)
    }

    /// What git says, if it says something.
    fn says(&self, args: &[&str]) -> Option<String> {
        self.git(args).ok().filter(|said| !said.is_empty())
    }

    fn own(&self, name: &str) -> Option<PathBuf> {
        let path = self.says(&["rev-parse", "--git-path", name])?;
        Some(self.at.join(path))
    }

    /// Everything in the folder but what git ignores, as git would keep it. `list`: where the list of its
    /// files is made, in place of the folder's own.
    fn snapshot(&self, list: &Path) -> Result<String, ApiError> {
        if let Some(own) = self.own("index").filter(|own| own.exists()) {
            // It knows which files are as they were.
            is_copied(&own, list)?;
        }
        let aside = [("GIT_INDEX_FILE", list)];
        self.with(&aside, &["add", "--all"], TAKES)?;
        let tree = self.with(&aside, &["write-tree"], TAKES);
        let _ = std::fs::remove_file(list);
        tree
    }

    fn head(&self) -> Option<String> {
        self.says(&["rev-parse", "--verify", "--quiet", "HEAD"])
    }

    /// One commit that holds it all.
    fn whole(&self, head: Option<&str>, list: &Path) -> Result<String, ApiError> {
        let tree = self.snapshot(list)?;
        let has = head.filter(|_| self.says(&["rev-parse", "HEAD^{tree}"]).as_ref() == Some(&tree));
        if let Some(head) = has {
            return Ok(head.to_owned());
        }
        let mut args = vec!["commit-tree", &tree, "-m", "Not committed yet"];
        args.extend(head.iter().flat_map(|head| ["-p", head]));
        self.git(&args)
    }

    /// What is in the folder and stays there.
    fn ignored(&self) -> Option<String> {
        let args = ["ls-files", "--others", "--ignored", "--exclude-standard"];
        let all = self.says(&[&args[..], &["--directory"]].concat())?;
        let all: Vec<&str> = all.lines().collect();
        let (named, more) = all.split_at(all.len().min(NAMED));
        let more = match more.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        Some(format!("{}{more}", named.join(", ")))
    }
}

/// The repository that `folder` is in, once its work can go along.
fn whole_tree(env: &Env, folder: &Path) -> Result<Tree, ApiError> {
    let top = Tree::at(env, folder).says(&["rev-parse", "--show-toplevel"]);
    let top = top.ok_or_else(|| {
        let folder = folder.display();
        ApiError::invalid(format!(
            "{folder} is not under git, so nothing of it can go along."
        ))
        .with_hint("`git init` there makes it possible.")
    })?;
    let tree = Tree::at(env, Path::new(&top));
    let is_in = |name: &&str| tree.own(name).is_some_and(|path| path.exists());
    if UNFINISHED.iter().any(is_in) {
        let why = format!("A merge or a rebase is not finished in {top}.");
        return Err(ApiError::conflict(why).with_hint(
            "Finish it, or take it back with `git merge --abort` or `git rebase --abort`.",
        ));
    }
    Ok(tree)
}

/// Whether the work in `folder` can go along, asked before anybody stops working there.
pub fn may_go(env: &Env, folder: &Path) -> Result<(), ApiError> {
    whole_tree(env, folder).map(drop)
}

/// Make the work in `folder` ready to go. `beside`: an empty folder for what is made on the way.
pub fn pack(env: &Env, folder: &Path, beside: &Path) -> Result<Packed, ApiError> {
    let tree = whole_tree(env, folder)?;
    let head = tree.head();
    let all = tree.whole(head.as_deref(), &beside.join("index"))?;
    tree.git(&["update-ref", LEFT, &all])?;
    let file = bundle(&tree, &beside.join(FILE))?;
    Ok(Packed {
        work: Bundled {
            branch: tree.says(&["symbolic-ref", "--short", "--quiet", "HEAD"]),
            head,
            all,
        },
        file,
        stays: tree.ignored(),
    })
}

impl Tree {
    /// What of the history another clone gets from the remote: all that is known of it, but for branches
    /// that are gone there by now, as after a pull request.
    fn elsewhere(&self) -> Vec<String> {
        if self.says(&["remote", "get-url", "origin"]).is_none() {
            return Vec::new();
        }
        let asked = self.with(&[], &["ls-remote", "--heads", "origin"], ASK);
        let known = [
            "for-each-ref",
            "--format=%(refname:lstrip=3)",
            "refs/remotes/origin",
        ];
        let known = self.says(&known).unwrap_or_default();
        let gone = asked.map_or_else(|_| Vec::new(), |asked| gone(&known, &asked));
        let but = gone.iter().map(|name| format!("--exclude=origin/{name}"));
        let all = but.chain(["--remotes=origin".to_owned()]);
        std::iter::once("--not".to_owned()).chain(all).collect()
    }
}

/// The branches of `known` that the remote, which told `told`, does not have.
fn gone<'a>(known: &'a str, told: &str) -> Vec<&'a str> {
    let name = |line: &str| Some(line.split_once("refs/heads/")?.1.to_owned());
    let there: HashSet<String> = told.lines().filter_map(name).collect();
    let is_gone = |name: &&str| *name != "HEAD" && !there.contains(*name);
    known.lines().filter(is_gone).collect()
}

/// What the remote does not have, in the file `to`.
fn bundle(tree: &Tree, to: &Path) -> Result<Option<PathBuf>, ApiError> {
    let there = tree.elsewhere();
    let there: Vec<&str> = there.iter().map(String::as_str).collect();
    let count = tree.git(&[&["rev-list", "--count", LEFT], &there[..]].concat())?;
    if count == "0" {
        return Ok(None);
    }
    let file = to.to_string_lossy();
    tree.git(&[&["bundle", "create", "--quiet", &file, LEFT], &there[..]].concat())?;
    Ok(Some(to.to_owned()))
}
