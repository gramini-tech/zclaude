//! The folder that a session is to work in, made ready for it by its machine before the agent
//! begins: fetched, or made and put under git, so that the agent's first change is one that can be
//! seen. What fails before the first check-in leaves everything as it was.

mod bare;
mod first;
mod github;
mod place;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;

pub(super) use self::bare::leave;
use self::first::Holds;
pub use self::place::{Is, Place};
use super::{Sessions, locked, projects};
use crate::fleet::cloud::account::SignIn;
use crate::fleet::entries::Kind;
use crate::fleet::store::Store;
use crate::model::api::{ApiError, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::proc::run;
use crate::model::router_state::hostname;
use crate::native::{fetched, shell_env};
use crate::session::ground::{self, Ground, Laid, Origin, Repository, Undone};
use crate::session::ids::SessionId;

/// Where a project goes that is fetched by its address.
pub const CODE: &str = "~/code";
/// A large folder takes this long to be checked in.
const CHECKS_IN: Duration = Duration::from_mins(30);
const FIRST: &str = "First check-in";
const WHY_LEFT_OUT: &str = "# Left out of the first check-in by cdeck";

/// A folder that is ready, and what was done for that.
pub(super) struct Ready {
    pub cwd: PathBuf,
    pub laid: Laid,
}

impl Ready {
    fn as_it_is(cwd: PathBuf) -> Self {
        let laid = Laid::default();
        Self { cwd, laid }
    }
}

/// Who makes it: a session of this machine.
pub(super) struct Maker<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
}

impl Sessions {
    /// `GET folder?at=`: what is there.
    pub fn lies_at(&self, at: &str) -> Reply {
        let (folder, place) = Place::of(&self.env, Path::new(at.trim()));
        let mut place = json!(place);
        if let Some(place) = place.as_object_mut() {
            place.insert("folder".to_owned(), json!(folder));
        }
        Ok(place)
    }

    /// The folder for the session `id`. One that was opened before has its own.
    pub(super) fn ready(&self, id: &SessionId, ground: Ground) -> Result<Ready, ApiError> {
        let was = self.opened(id).ok();
        let ground = was.map_or(ground, |opened| Ground::at(&opened.cwd));
        let maker = Maker {
            home: &self.home,
            env: &self.env,
        };
        maker.ready(ground, id)
    }
}

/// The folder of its own that the session `id` gets.
#[must_use]
pub fn own(env: &Env, called: &str, id: &SessionId) -> PathBuf {
    projects::whole(env, &ground::own(called, id))
}

impl Maker<'_> {
    /// Make ready what `ground` names, for the session `id`.
    pub(super) fn ready(&self, ground: Ground, id: &SessionId) -> Result<Ready, ApiError> {
        match ground {
            Ground::None { called } => {
                let called = called.unwrap_or_default();
                self.lay(&own(self.env, &called, id), false, None)
            }
            Ground::Known { project, from } => self.fetch(Path::new(&project), from.as_ref()),
            Ground::Address { address } => {
                let origin = Origin {
                    url: address,
                    branch: None,
                };
                let to = PathBuf::from(format!("{CODE}/{}", origin.name()));
                self.fetch(&to, Some(&origin))
            }
            Ground::Folder {
                folder,
                fresh,
                repository,
            } => self.lay(&folder, fresh, repository.as_ref()),
        }
    }

    fn fetch(&self, named: &Path, from: Option<&Origin>) -> Result<Ready, ApiError> {
        let was_there = projects::whole(self.env, named).exists();
        let mut ready = Ready::as_it_is(projects::folder(self.env, named, from)?);
        let fetched = from.filter(|_| !was_there);
        let fetched = fetched.map(|from| format!("Fetched {} from {}", from.name(), from.url));
        ready.laid.did.extend(fetched);
        Ok(ready)
    }

    fn lay(
        &self,
        named: &Path,
        is_fresh: bool,
        repository: Option<&Repository>,
    ) -> Result<Ready, ApiError> {
        // Two that are to begin in one folder do not both make it.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = locked(&ONE);
        let (folder, place) = Place::of(self.env, named);
        let shown = folder.display().to_string();
        if let Some(why) = place.why {
            return Err(ApiError::invalid(format!("{shown}: {why}")));
        }
        if is_fresh && place.is != Is::Free {
            return Err(ApiError::conflict(format!(
                "There is something in {shown} already."
            )));
        }
        let mut ready = Ready::as_it_is(folder);
        if place.is != Is::Git {
            self.begins(&mut ready)?;
        }
        if let Some(repository) =
            repository.filter(|_| place.from.is_none() && ready.laid.failed.is_none())
        {
            self.connects(&mut ready, repository);
        }
        Ok(ready)
    }

    /// Put the folder under git, with all that belongs into it checked in.
    fn begins(&self, ready: &mut Ready) -> Result<(), ApiError> {
        let folder = ready.cwd.clone();
        let was_there = folder.exists();
        std::fs::create_dir_all(&folder)
            .map_err(|error| ApiError::invalid(format!("{}: {error}", folder.display())))?;
        if shell_env::program(self.env, "git").is_none() {
            ready.laid.failed = Some(Undone {
                why: format!(
                    "There is no git on {}, so nothing shows what changes.",
                    hostname()
                ),
                again: None,
            });
            return Ok(());
        }
        let holds = Holds::of(&folder);
        let lists = folder.join(".gitignore");
        let before = std::fs::read(&lists).ok();
        let done = left_out(&lists, before.as_deref(), &holds)
            .map_err(ApiError::from)
            .and_then(|()| self.checks_in(&folder));
        if let Err(why) = done {
            undo(&folder, before.as_deref(), was_there);
            return Err(why);
        }
        ready.laid.did.extend(told(&folder, was_there, &holds));
        Ok(())
    }

    fn checks_in(&self, folder: &Path) -> Result<(), ApiError> {
        let vars = shell_env::whole_held(self.env);
        let git = |args: &[&str]| {
            let mut git = fetched::git(vars.clone());
            // A signature would ask for a password that nobody is there to give.
            git.args(["-c", "commit.gpgsign=false"]).args(args);
            git.current_dir(folder);
            git
        };
        let asked = |args: &[&str]| did(&mut git(args));
        asked(&["init", "--quiet"])?;
        asked(&["add", "--all"])?;
        let mut commit = git(&["commit", "--quiet", "--allow-empty", "--message", FIRST]);
        let is_known = run(&mut git(&["config", "user.email"]), None, CHECKS_IN)?.ok;
        if !is_known {
            commit.envs(self.identity());
        }
        did(&mut commit)
    }

    /// For a git that does not know who works here: whoever signed the fleet in.
    fn identity(&self) -> Vec<(String, String)> {
        let sign_in = || {
            let held = Store::of(self.home).ok()?.held().ok()?;
            held.entries.get::<SignIn>(&Kind::Cloud.alone())
        };
        let user = ["USER", "USERNAME"]
            .iter()
            .find_map(|name| self.env.get(name));
        let user = user.map_or_else(|| "cdeck".to_owned(), ToString::to_string);
        let email = sign_in().map_or_else(|| format!("{user}@{}", hostname()), |is| is.email);
        ["AUTHOR", "COMMITTER"]
            .iter()
            .flat_map(|who| {
                [
                    (format!("GIT_{who}_NAME"), user.clone()),
                    (format!("GIT_{who}_EMAIL"), email.clone()),
                ]
            })
            .collect()
    }

    fn connects(&self, ready: &mut Ready, repository: &Repository) {
        match github::make(self.env, &ready.cwd, repository) {
            Ok(did) => ready.laid.did.push(did),
            Err(why) => ready.laid.failed = Some(why),
        }
    }
}

fn did(command: &mut Command) -> Result<(), ApiError> {
    let ran = run(command, None, CHECKS_IN)?;
    if ran.ok {
        return Ok(());
    }
    let why = crate::model::logger::redact(&ran.text());
    Err(ApiError::invalid(format!(
        "git did not take the folder: {why}"
    )))
}

/// Name in `.gitignore` what stays out.
fn left_out(lists: &Path, before: Option<&[u8]>, holds: &Holds) -> std::io::Result<()> {
    let lines = holds.lines();
    if lines.is_empty() {
        return Ok(());
    }
    let mut text = before.unwrap_or_default().to_vec();
    if !text.is_empty() && !text.ends_with(b"\n") {
        text.push(b'\n');
    }
    text.extend(format!("{WHY_LEFT_OUT}\n{}\n", lines.join("\n")).bytes());
    std::fs::write(lists, text)
}

/// Leave the folder as it was before, and none where there was none.
fn undo(folder: &Path, before: Option<&[u8]>, was_there: bool) {
    let _ = std::fs::remove_dir_all(folder.join(".git"));
    let lists = folder.join(".gitignore");
    let _ = match before {
        Some(text) => std::fs::write(&lists, text),
        None => std::fs::remove_file(&lists),
    };
    if !was_there {
        // Only an empty one goes.
        let _ = std::fs::remove_dir(folder);
    }
}

/// What the person reads of it.
fn told(folder: &Path, was_there: bool, holds: &Holds) -> Vec<String> {
    let shown = folder.display();
    let made = match holds.files {
        0 if was_there => format!("Put {shown} under git"),
        0 => format!("Made {shown} and put it under git"),
        1 => format!("Put {shown} under git and checked in 1 file"),
        files => format!("Put {shown} under git and checked in {files} files"),
    };
    let left = holds.out.iter();
    let left = left.map(|left| {
        format!(
            "Left {} out of git, in .gitignore: it {}",
            left.path, left.why
        )
    });
    std::iter::once(made).chain(left).collect()
}
