//! The projects of this machine: the folders its sessions worked in, with where each comes from.
//! The same project on another machine is known by that, whatever its folder is called there; and a
//! machine that does not have it clones it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Sessions, locked, shelf};
use crate::model::api::{ApiError, Reply};
use crate::model::env::Env;
use crate::model::proc::{Ran, run, side_by_side};
use crate::model::router_state::hostname;
use crate::native::shell_env;

/// How long a question to git may take, and a clone.
const ASK: Duration = Duration::from_secs(5);
const CLONE: Duration = Duration::from_mins(30);

/// Where a project is cloned from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl Origin {
    /// The same for every way to write one address: over ssh or https, with `.git` or without.
    #[must_use]
    pub fn key(&self) -> String {
        let url = self.url.trim();
        let (host, path) = match url.split_once("://") {
            Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
            None => url.split_once(':').unwrap_or(("", url)),
        };
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host).to_lowercase();
        let path = path.trim_matches('/');
        format!("{host}/{}", path.strip_suffix(".git").unwrap_or(path))
    }
}

/// A folder that a team can work in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub path: PathBuf,
    /// The same as `~/…`, for a machine whose person has another folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// The folder's place in its repository, empty for the root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub within: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Origin>,
}

impl Project {
    /// The repository's root, as `~/…` where it is the person's.
    #[must_use]
    pub fn root(&self) -> String {
        let whole = self
            .home
            .clone()
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned());
        let root = whole.strip_suffix(self.within.as_str()).unwrap_or(&whole);
        root.trim_end_matches('/').to_owned()
    }
}

fn person(env: &Env) -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|name| env.get(name))
        .map(PathBuf::from)
}

/// `path` with the person's folder in place of `~`.
#[must_use]
pub fn whole(env: &Env, path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), person(env)) {
        (Ok(rest), Some(person)) => person.join(rest),
        _ => path.to_owned(),
    }
}

/// git for reading: nothing that the repository sets up runs, and nobody is asked. What it said may be
/// nothing; `None` is a git that failed.
fn said(folder: &Path, args: &[&str]) -> Option<String> {
    let mut git = Command::new("git");
    git.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
    ])
    .arg("-C")
    .arg(folder)
    .args(args)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_OPTIONAL_LOCKS", "0");
    let ran = run(&mut git, None, ASK).ok().filter(|ran| ran.ok)?;
    Some(ran.stdout.trim().to_owned())
}

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    said(folder, args).filter(|said| !said.is_empty())
}

/// An address without the login that some keep in it: that is this machine's.
fn without_login(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme @ ("http" | "https"), rest)) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or(host);
            format!("{scheme}://{host}/{path}")
        }
        _ => url.to_owned(),
    }
}

/// What is known of `folder`; `None` when there is none.
#[must_use]
pub fn of(folder: &Path, env: &Env) -> Option<Project> {
    if !folder.is_dir() {
        return None;
    }
    let real = |at: &Path| crate::model::spelling::real(at).unwrap_or_else(|_| at.to_owned());
    let home = person(env)
        .and_then(|person| Some(real(folder).strip_prefix(real(&person)).ok()?.to_owned()))
        .map(|rest| format!("~/{}", rest.to_string_lossy()));
    let url = git(folder, &["remote", "get-url", "origin"]).map(|url| without_login(&url));
    let from = url.map(|url| Origin {
        url,
        branch: git(folder, &["symbolic-ref", "--short", "HEAD"]),
    });
    let within = git(folder, &["rev-parse", "--show-prefix"]);
    let within = within.map_or_else(String::new, |at| at.trim_end_matches('/').to_owned());
    Some(Project {
        path: folder.to_owned(),
        home,
        within,
        from,
    })
}

/// What `folder` holds that its remote does not, in words: a clone elsewhere starts without it.
#[must_use]
pub fn only_here(folder: &Path) -> Option<String> {
    let count = |args: &[&str]| said(folder, args).map(|said| said.lines().count());
    let commits = count(&["log", "--format=%h", "HEAD", "--not", "--remotes"]);
    let files = count(&["status", "--porcelain", "--ignore-submodules"]);
    let (Some(commits), Some(files)) = (commits, files) else {
        return Some("work that git could not list".to_owned());
    };
    let some = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let both = [
        some(
            commits,
            "commit that is not pushed",
            "commits that are not pushed",
        ),
        some(files, "changed file", "changed files"),
    ];
    let both: Vec<String> = both.into_iter().flatten().collect();
    (!both.is_empty()).then(|| both.join(" and "))
}

/// Whether git may be given this address: one of its own programs (`ext::`) or an option is none.
fn is_address(url: &str) -> bool {
    let scheme = url.split_once("://").map(|(scheme, _)| scheme);
    let is_known = scheme.map_or_else(
        || {
            let host = url.split_once(':').map_or("", |(host, _)| host);
            host.len() > 1 && !host.contains('/') && !url.contains("::")
        },
        |scheme| ["https", "http", "ssh", "git", "file"].contains(&scheme),
    );
    is_known && !url.starts_with('-') && !url.contains(char::is_control)
}

/// Clone a project to `to`. One at a time; two who ask for the same one get it once.
pub fn clone(from: &Origin, to: &Path, env: &Env) -> Result<(), ApiError> {
    static ONE: Mutex<()> = Mutex::new(());
    let branch = from.branch.as_deref().filter(|name| !name.is_empty());
    if !is_address(&from.url) || branch.is_some_and(|name| name.starts_with('-')) {
        return Err(ApiError::invalid(format!(
            "{:?} is no address of a repository.",
            from.url
        )));
    }
    let _one = locked(&ONE);
    if to.exists() {
        return Ok(());
    }
    let (Some(parent), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(ApiError::invalid("there is no folder to clone into"));
    };
    std::fs::create_dir_all(parent)?;
    // Beside it until it is whole: what a cut left is no project.
    let part = parent.join(format!(".{}.cdeck-clone", name.to_string_lossy()));
    if part.exists() {
        std::fs::remove_dir_all(&part)?;
    }
    tracing::info!(to = %to.display(), "clones a project");
    let mut git = Command::new("git");
    if !cfg!(test) {
        git.env_clear().envs(shell_env::whole_held(env));
    }
    git.args(["clone", "--quiet"]);
    if let Some(branch) = branch {
        git.args(["--branch", branch]);
    }
    git.arg("--")
        .arg(&from.url)
        .arg(&part)
        .current_dir(parent)
        .env("GIT_TERMINAL_PROMPT", "0");
    if env.get("GIT_SSH_COMMAND").is_none() {
        git.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    }
    let ran = run(&mut git, None, CLONE)?;
    if ran.ok {
        std::fs::rename(&part, to)?;
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(&part);
    Err(refused(from, &ran))
}

fn refused(from: &Origin, ran: &Ran) -> ApiError {
    let why = if ran.timed_out {
        "it took over 30 minutes".to_owned()
    } else {
        let text = crate::model::logger::redact(&ran.text());
        let last: Vec<&str> = text.lines().rev().take(3).collect();
        last.into_iter().rev().collect::<Vec<_>>().join(" ")
    };
    let here = hostname();
    let is_branch = why.contains("Remote branch") && why.contains("not found");
    ApiError::invalid(format!("{} was not cloned on {here}: {why}", from.url)).with_hint(
        if is_branch {
            "Push the branch first, or start the team on a machine that has it.".to_owned()
        } else {
            format!(
                "git on {here} needs its own sign-in for it, such as an ssh key or `gh auth login`."
            )
        },
    )
}

impl Sessions {
    /// `GET projects`: every folder that a session worked in and that is there.
    pub fn projects(&self) -> Reply {
        let folders: BTreeSet<PathBuf> = shelf::list(&self.home)
            .iter()
            .filter(|row| row.pointer("/opened/parent").is_none_or(Value::is_null))
            .filter_map(|row| row.pointer("/opened/cwd")?.as_str())
            .map(PathBuf::from)
            .collect();
        let all = side_by_side(folders.into_iter().collect(), |at: PathBuf| {
            of(&at, &self.env)
        });
        let all: Vec<Project> = all.into_iter().flatten().collect();
        Ok(json!({ "projects": all }))
    }
}

#[cfg(test)]
#[path = "projects_tests.rs"]
pub(crate) mod tests;
