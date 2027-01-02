//! What the model can do. A tool is its name, the shape of its input, what a call may touch and
//! a function from input to blocks; the gate, the fence and the order in which calls run are all
//! worked out from what it may touch, so none of them has a list of tools.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, OptionFuture};
use serde_json::{Value, json};

use super::cancel::Cancel;
use super::files::Files;
use super::gate::Gate;
use super::gate::act::Act;
use super::gate::lent::Lent;
use super::guide::Guide;
use super::opinion::Past;
use super::team::Team;
use super::undo::Undo;
use crate::model::pool::blocking;
use crate::session::ask::Ask;
use crate::session::block::{Block, say_all};
use crate::session::event::{RunEnd, Touched};
use crate::session::ids::{CallId, PileId};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::pile::Piles;

pub mod about;
pub mod ask;
pub mod edit;
pub mod input;
pub mod later;
pub mod list;
pub mod look;
pub mod more;
pub mod notebook;
pub mod shell;
pub mod task;
pub mod web;

pub trait Tool: Sync {
    fn name(&self) -> &'static str;
    /// For the model.
    fn about(&self) -> &'static str;
    /// The same for a model that is guided like this, where that makes a difference.
    fn about_for(&self, _: Guide) -> &'static str {
        self.about()
    }
    /// The JSON schema of its input.
    fn input(&self) -> Value;
    /// What this call may touch.
    fn touch(&self, input: &Value) -> Touch;
    /// The input with what the model left out and the session knows. What it gives is judged and run.
    fn whole(&self, input: &Value, _: &Cx) -> Value {
        input.clone()
    }
    /// The same in detail, for the gate: every single thing the call does, in the words that hooks
    /// and permission rules know. None for one whose input makes no sense: `run` says why.
    fn acts(&self, _: &Value, _: &Path) -> Vec<Act> {
        vec![]
    }
    /// The input without some of its acts, where the others can be done alone.
    fn without(&self, _: &Value, _: &[usize]) -> Option<Value> {
        None
    }
    /// The input with another command in place of the one it runs.
    fn with_command(&self, _: &Value, _: &str) -> Option<Value> {
        None
    }
    /// What the person sees before they allow it; an error when it could not be done anyway.
    fn preview(&self, _: &Value, _: &Cx) -> Result<Vec<Block>, String> {
        Ok(vec![])
    }
    /// Why it could not be done anyway, as far as that is known. It is looked at before a hook hears
    /// of the call: one that counts children is not to count those that never were.
    fn unfit(&self, _: &Value, _: &Cx) -> Option<String> {
        None
    }
    /// Do it. Whatever it waits for is awaited, and what reads files or computes is done on the pool
    /// ([`blocking`]), so that no call holds the session up.
    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done>;
}

/// The furthest that a call may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    /// Reads this machine; runs beside other calls.
    Read,
    /// Reaches out to the network.
    Reach,
    Write,
    /// Runs a program.
    Run,
}

/// What a call works with: the session's, but for `cancel`, which is its turn's.
#[derive(Clone)]
pub struct Cx {
    pub cwd: PathBuf,
    pub piles: Piles,
    pub cancel: Cancel,
    pub journal: Arc<Journal>,
    /// The session so far, as rules judge it.
    pub past: Arc<Past>,
    pub jobs: Arc<shell::Jobs>,
    pub files: Arc<Files>,
    pub undo: Arc<Undo>,
    pub more: Arc<more::Shelf>,
    pub net: Arc<web::Net>,
    pub gate: Arc<Gate>,
    /// The way to its children.
    pub team: Arc<Team>,
    /// The call that is done with it, where a model made one.
    pub call: Option<CallId>,
    /// The files that this call may change.
    pub cleared: Cleared,
    /// What skills have brought along for this turn.
    pub lent: Arc<Lent>,
    /// It is a hook that looks around, and no other hook hears of it.
    pub is_a_hooks: bool,
}

/// What came of asking the person.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Given(Value),
    /// The ask was closed without one.
    Nobody,
    /// None came in the time that there was.
    Late,
    /// The turn was stopped.
    Stopped,
}

impl Cx {
    /// Do a whole call that only reads files and computes, beside the session.
    pub fn whole<'a>(
        &'a self,
        input: &Value,
        work: fn(&Value, &Self) -> Done,
    ) -> BoxFuture<'a, Done> {
        let input = input.clone();
        Box::pin(self.blocking(move |cx| work(&input, cx)))
    }

    /// Do what only reads files and computes, beside the session.
    pub async fn blocking<R: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> R + Send + 'static,
    ) -> R {
        let cx = self.clone();
        blocking(move || work(&cx)).await
    }
}

/// Ask, and wait until there is an answer.
pub async fn hear(ask: Ask, cx: &Cx) -> Result<Answer, LogError> {
    hear_within(ask, None, cx).await
}

/// Ask, and wait for an answer no longer than this.
pub async fn hear_within(ask: Ask, limit: Option<Duration>, cx: &Cx) -> Result<Answer, LogError> {
    let id = ask.id.clone();
    let is_late = OptionFuture::from(limit.map(tokio::time::sleep));
    let answer = tokio::select! {
        answer = cx.journal.ask(ask) => Some(answer),
        () = cx.cancel.cancelled() => None,
        Some(()) = is_late => return cx.journal.void(&id).map(|()| Answer::Late),
    };
    match answer {
        Some(answer) => Ok(answer?.map_or(Answer::Nobody, Answer::Given)),
        None => cx.journal.void(&id).map(|()| Answer::Stopped),
    }
}

/// The files that the gate has let a call change. A path is looked up again when it is written,
/// and a link may have been put in its place since.
#[derive(Debug, Clone, Default)]
pub enum Cleared {
    /// What does not come through the gate.
    #[default]
    None,
    Only(Arc<BTreeSet<PathBuf>>),
    #[cfg(test)]
    All,
}

impl Cleared {
    #[must_use]
    pub fn holds(&self, path: &Path) -> bool {
        match self {
            Self::None => false,
            Self::Only(paths) => paths.contains(path),
            #[cfg(test)]
            Self::All => true,
        }
    }
}

/// How a call ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub how: RunEnd,
    pub shown: Vec<Block>,
    pub full: Option<PileId>,
    pub touched: Vec<Touched>,
}

impl Done {
    #[must_use]
    pub fn ok(shown: Vec<Block>) -> Self {
        Self {
            how: RunEnd::Ok,
            shown,
            full: None,
            touched: vec![],
        }
    }

    #[must_use]
    pub fn stopped() -> Self {
        Self {
            how: RunEnd::Stopped,
            ..Self::ok(vec![])
        }
    }

    #[must_use]
    pub fn failed(why: impl Into<String>) -> Self {
        Self {
            how: RunEnd::Failed { exit: None },
            ..Self::ok(vec![Block::text(why)])
        }
    }

    /// Why it was not done, in plain words.
    #[must_use]
    pub fn why(self) -> String {
        match self.how {
            RunEnd::Denied(why) => why,
            RunEnd::Stopped => "the session was stopped".to_owned(),
            _ => say_all(&self.shown),
        }
    }

    /// This, and then `next`, whose end is that of both.
    #[must_use]
    pub fn then(self, next: Self) -> Self {
        Self {
            shown: [self.shown, next.shown].concat(),
            touched: [self.touched, next.touched].concat(),
            ..next
        }
    }
}

static ALL: [&dyn Tool; 9] = [
    &look::Look,
    &edit::Edit,
    &shell::Shell,
    &web::Web,
    &more::More,
    &ask::Ask,
    &list::List,
    &task::Task,
    &later::Later,
];

#[must_use]
pub fn all() -> &'static [&'static dyn Tool] {
    &ALL
}

#[must_use]
pub fn find(name: &str) -> Option<&'static dyn Tool> {
    ALL.iter().copied().find(|t| t.name() == name)
}

/// The definitions as a request carries them, in fixed order.
#[must_use]
pub fn definitions(guide: Guide) -> Value {
    all()
        .iter()
        .map(|t| json!({ "name": t.name(), "description": t.about_for(guide), "input_schema": t.input() }))
        .collect()
}

/// A path as the model wrote it, from the session's folder; `~` is the person's home.
#[must_use]
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest);
    }
    let whole = cwd.join(path);
    if cfg!(windows) {
        // One kind of separator: hooks and editors compare paths as words.
        whole.components().collect()
    } else {
        whole
    }
}

/// A path as it is shown: from the session's folder where it is inside it.
#[must_use]
pub fn shown_path(cwd: &Path, path: &Path) -> String {
    let short = path.strip_prefix(cwd).unwrap_or(path);
    if short.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        crate::model::spelling::worded(short)
    }
}

/// What is shown of a text that may be long, with secrets masked: all of it, or its start and end
/// and the number of the pile that has the rest.
fn kept(cx: &Cx, text: &str, max: usize) -> (String, Option<PileId>) {
    use std::io::Write as _;
    let masked = crate::model::logger::redact_shown(text);
    if masked.len() <= max {
        return (masked, None);
    }
    let pile = cx.piles.grow().and_then(|(pile, mut file)| {
        file.write_all(text.as_bytes())?;
        Ok(pile)
    });
    let head = masked.floor_char_boundary(max / 4 * 3);
    let tail = masked.floor_char_boundary(masked.len() - max / 4);
    let (head, tail) = (
        masked.get(..head).unwrap_or_default(),
        masked.get(tail..).unwrap_or_default(),
    );
    let left = masked.len() - head.len() - tail.len();
    match pile {
        Ok(pile) => (
            format!("{head}\n[{left} bytes left out; all of it is #{pile}]\n{tail}"),
            Some(pile),
        ),
        Err(error) => (
            format!("{head}\n[{left} bytes left out, and not kept: {error}]\n{tail}"),
            None,
        ),
    }
}

/// The file of a kept output that is named as a path, such as `#12`.
fn pile_file(cx: &Cx, path: &str) -> Option<PathBuf> {
    let pile = PileId(path.trim().strip_prefix('#')?.to_owned());
    cx.piles.path(&pile).filter(|p| p.is_file())
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;

    /// What `pick` finds in the log of the session of `cx`.
    pub fn logged<T>(cx: &Cx, pick: impl Fn(crate::session::event::Body) -> Option<T>) -> Vec<T> {
        let events = cx.journal.events().unwrap().into_iter();
        events.filter_map(|event| pick(event.body)).collect()
    }

    /// Wait for `work` from a test that is not async itself, or has many calls of it.
    pub fn held<T>(work: impl Future<Output = T>) -> T {
        use tokio::runtime::{Handle, Runtime};
        static OURS: std::sync::LazyLock<Runtime> =
            std::sync::LazyLock::new(|| Runtime::new().unwrap());
        match Handle::try_current() {
            Ok(theirs) => tokio::task::block_in_place(|| theirs.block_on(work)),
            Err(_) => OURS.block_on(work),
        }
    }

    /// Stands in for this program where a fence is put up by it or a command kept: runs the command,
    /// unfenced, with its errors apart from its output where it is spoken to. A program that it would
    /// start on an account is `plan` beside it, and one that it starts on none is `fake`.
    #[cfg(unix)]
    pub fn program(folder: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = folder.join("program");
        let text = r#"#!/bin/sh
case $1 in
  --quiet) exec "${0%/*}/plan" "$@";;
  exec) exec "${0%/*}/fake" "$@";;
esac
as="$1 $2"
while [ "$1" != -- ]; do shift; done
shift
case $as in "keep --talk") exec "$@";; keep*) ;; *) exec "$@";; esac
"$@" 2>&1
echo "exit $?" >&2
"#;
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// A scratch folder with a session in it.
    pub fn cx() -> (tempfile::TempDir, Cx) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = crate::model::spelling::real(dir.path())
            .unwrap()
            .join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let home = crate::model::paths::Home::at(dir.path().join("home"));
        let opened = crate::session::log::testkit::opened("s");
        drop(crate::session::log::Writer::open(&home, opened).unwrap());
        let journal = Arc::new(Journal::resume(&home, &"s".into()).unwrap());
        let cx = Cx {
            piles: journal.piles().clone(),
            cancel: Cancel::default(),
            jobs: Arc::new(shell::Jobs::new(shell::Keeper::Here, Arc::default())),
            past: Arc::default(),
            files: Arc::default(),
            undo: Arc::default(),
            more: Arc::default(),
            net: Arc::default(),
            gate: Arc::new(Gate::open(&cwd)),
            team: Arc::default(),
            call: None,
            cleared: Cleared::All,
            lent: Arc::default(),
            is_a_hooks: false,
            journal,
            cwd,
        };
        (dir, cx)
    }
}
