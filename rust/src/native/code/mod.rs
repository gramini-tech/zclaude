//! What language servers know of the code. The daemon runs them, one for each project and language,
//! whatever the number of sessions there: one may take gigabytes. They start in the projects that the
//! person trusts, inside the same fence as the commands of a session, since a project's own files say
//! what some of them run. Nobody waits for one that starts or is slow: a session then hears nothing.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

mod client;
mod faults;
mod known;
mod marks;
mod seen;
mod start;
mod talk;
#[cfg(test)]
mod tests;
mod wire;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::native::gate::act::real;
use crate::native::plugins::Plugin;
use client::Client;
pub use faults::Fault;
use known::Known;
pub use known::first;
pub use seen::ending;
use start::Project;
use talk::locked;

/// The programs that would read the project at `root`, of those that `plugins` name: they start once
/// the person trusts it. Blocking.
#[must_use]
pub fn wanted(plugins: &[Arc<Plugin>], root: &Path) -> Vec<String> {
    let all = known::of(plugins.iter().map(|plugin| &**plugin)).into_iter();
    let here = all.filter(|known| seen::has(root, &known.endings()));
    here.map(|known| known.command).collect()
}

/// So long a look waits for names, and an edit for errors. Whoever asks for them over the daemon adds
/// what the way there takes.
pub const NAMES: Duration = Duration::from_millis(300);
pub const ERRORS: Duration = Duration::from_millis(2500);
/// A server that nobody has asked for this long is stopped.
const IDLE: Duration = Duration::from_mins(10);
/// What the settings say of a project counts this long, and one that failed is not tried again before.
const FRESH: Duration = Duration::from_mins(1);

/// What a session asks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Question {
    /// What these lines are part of.
    Names { files: Vec<Lines> },
    /// Which errors these files have that they did not have before.
    Errors { files: Vec<Was> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lines {
    pub path: PathBuf,
    pub lines: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Was {
    pub path: PathBuf,
    pub text: String,
}

/// What a line is part of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub path: PathBuf,
    pub line: u64,
    pub name: String,
}

/// The new errors of a file, and who found them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Broken {
    pub path: PathBuf,
    pub by: String,
    pub faults: Vec<Fault>,
}

/// The endings of the files that there is a server for.
#[must_use]
pub fn endings(plugins: &[Arc<Plugin>]) -> BTreeSet<String> {
    let all = known::of(plugins.iter().map(|plugin| &**plugin)).into_iter();
    all.flat_map(|one| one.endings()).collect()
}

/// The programs that the language servers of a plugin are.
#[must_use]
pub fn programs(plugin: &Plugin) -> Vec<String> {
    let all = known::of([plugin]).into_iter();
    all.map(|one| one.command).collect()
}

/// A server, from when it is started until nobody has needed it for long.
struct Slot {
    known: Known,
    since: Instant,
    used: Mutex<Instant>,
    /// `None` in it: it did not start.
    client: OnceCell<Option<Arc<Client>>>,
}

impl Slot {
    fn new(known: Known) -> Self {
        Self {
            known,
            since: Instant::now(),
            used: Mutex::new(Instant::now()),
            client: OnceCell::new(),
        }
    }

    fn is_over(&self) -> bool {
        let is_gone = |client: &Option<Arc<Client>>| client.as_ref().is_none_or(|c| c.is_gone());
        self.client.get().is_some_and(is_gone) && self.since.elapsed() > FRESH
    }
}

type Slots = Mutex<HashMap<(PathBuf, String), Arc<Slot>>>;

/// All servers of this machine.
pub struct Code {
    home: Home,
    env: Env,
    slots: Arc<Slots>,
    projects: tokio::sync::Mutex<HashMap<PathBuf, (Instant, Arc<Project>)>>,
}

impl Code {
    #[must_use]
    pub fn new(home: Home, env: Env) -> Self {
        Self {
            home,
            env,
            slots: Arc::default(),
            projects: tokio::sync::Mutex::default(),
        }
    }

    /// What there is to say to a session that works in `cwd`, in the time that it has.
    pub async fn answer(&self, cwd: &Path, question: Question) -> Value {
        let project = self.project(cwd).await;
        match question {
            Question::Names { files } => {
                let all = files.into_iter().map(|file| self.names(&project, file));
                json!(join_all(all).await.concat())
            }
            Question::Errors { files } => {
                let all = files.into_iter().map(|file| self.errors(&project, file));
                let found: Vec<Broken> = join_all(all).await.into_iter().flatten().collect();
                json!(found)
            }
        }
    }

    async fn project(&self, cwd: &Path) -> Arc<Project> {
        let mut all = self.projects.lock().await;
        if let Some((at, project)) = all.get(cwd)
            && at.elapsed() < FRESH
        {
            return Arc::clone(project);
        }
        let (at, home, env) = (cwd.to_owned(), self.home.clone(), self.env.clone());
        let project = blocking(move || Project::read(&at, &home, &env)).await;
        let project = Arc::new(project);
        all.insert(cwd.to_owned(), (Instant::now(), Arc::clone(&project)));
        project
    }

    async fn names(&self, project: &Arc<Project>, file: Lines) -> Vec<Part> {
        let Some((client, _)) = self.of(project, &file.path).await else {
            return vec![];
        };
        let marks = tokio::time::timeout(NAMES, client.marks(&file.path)).await;
        let marks = marks.ok().flatten().unwrap_or_default();
        let part = |line: &u64| {
            Some(Part {
                path: file.path.clone(),
                line: *line,
                name: marks::around(&marks, *line)?.to_owned(),
            })
        };
        file.lines.iter().filter_map(part).collect()
    }

    async fn errors(&self, project: &Arc<Project>, file: Was) -> Option<Broken> {
        let (client, by) = self.of(project, &file.path).await?;
        let new = client.new_faults(&file.path, &file.text);
        let faults = tokio::time::timeout(ERRORS, new).await.ok()??;
        (!faults.is_empty()).then_some(Broken {
            path: file.path,
            by,
            faults,
        })
    }

    /// The server for a file of the project, if it runs by now; else it starts, for the next time.
    async fn of(&self, project: &Arc<Project>, path: &Path) -> Option<(Arc<Client>, String)> {
        let known = project.known_for(path)?.clone();
        // A link may lead out of what the person trusts.
        let (at, root) = (path.to_owned(), project.root.clone());
        blocking(move || real(&at).starts_with(real(&root)))
            .await
            .then_some(())?;
        let name = known.name.clone();
        let slot = self.slot(project, known);
        *locked(&slot.used) = Instant::now();
        let client = slot.client.get()?.clone()?;
        (!client.is_gone()).then_some((client, name))
    }

    fn slot(&self, project: &Arc<Project>, known: Known) -> Arc<Slot> {
        let key = (project.root.clone(), known.name.clone());
        let mut slots = locked(&self.slots);
        if let Some(slot) = slots.get(&key)
            && slot.known == known
            && !slot.is_over()
        {
            return Arc::clone(slot);
        }
        let slot = Arc::new(Slot::new(known));
        slots.insert(key.clone(), Arc::clone(&slot));
        drop(slots);
        let (project, begun) = (Arc::clone(project), Arc::clone(&slot));
        tokio::spawn(async move {
            let client = project.start(&begun.known).await.map(Arc::new);
            let _ = begun.client.set(client);
        });
        tokio::spawn(look_after(Arc::clone(&self.slots), key, Arc::clone(&slot)));
        slot
    }
}

/// Stop a server once nobody has asked it for long. Its program ends with the last hold on it.
async fn look_after(slots: Arc<Slots>, key: (PathBuf, String), slot: Arc<Slot>) {
    loop {
        let idle = locked(&slot.used).elapsed();
        let Some(left) = IDLE.checked_sub(idle).filter(|left| !left.is_zero()) else {
            break;
        };
        tokio::time::sleep(left).await;
    }
    let mut slots = locked(&slots);
    if slots.get(&key).is_some_and(|now| Arc::ptr_eq(now, &slot)) {
        slots.remove(&key);
    }
}
