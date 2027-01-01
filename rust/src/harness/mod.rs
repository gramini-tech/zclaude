//! Who does a session's work. A harness is asked what it can do and never which one it is:
//! outside this folder nothing names one. Launching, the bar, the session page, the deck, asks,
//! stopping and moving are written once, against this interface.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use futures_util::future::{BoxFuture, ready};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::web;
use crate::session::ask::Field;
use crate::session::daemon::Daemon;
use crate::session::event::{Body, Fault, Opened};
use crate::session::ids::ItemId;
use crate::session::journal::Journal;
use crate::session::order::{Order, Refused};

pub mod agent;
mod claude_code;
pub mod desk;
pub use claude_code::processes;
pub mod seen;

/// Accounts that only their maker's own program may use, spent by a session of our own.
pub use claude_code::plan;
pub(crate) use claude_code::program;
/// Sessions that a person runs in a window of their own.
pub use claude_code::seat;
#[cfg(unix)]
#[cfg(test)]
pub use claude_code::testkit;
pub use claude_code::transcript::slug_of;

/// Something written down that a person calls up by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Command {
    pub name: String,
    /// When to use it.
    pub about: String,
    /// What may follow the name; empty where that is in what is said of it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub takes: String,
}

/// Where a session's harness shows itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    Terminal,
    Editor,
    Headless,
}

pub trait Harness: Send + Sync {
    /// Its name in settings and on the command line.
    fn id(&self) -> &str;

    /// Whether it can start here now; the fault says what is missing and what to do.
    fn ready(&self, at: Place, env: &Env) -> Result<Ready, Fault>;

    fn can(&self, at: Place) -> Can;

    /// What can be set for a session, as a form like any other.
    fn options(&self, at: Place) -> Vec<Field>;

    /// What a person can call up in a session in this folder as `/name`.
    fn commands(&self, _cwd: &Path, _: &Home, _: &Env) -> Vec<Command> {
        vec![]
    }

    /// Start working on the session of `start`; what happens goes into its journal.
    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault>;

    /// Whether it is a program with a screen of its own: in a terminal it is started with the
    /// account's login, and nothing of ours is drawn but the bar.
    fn has_window(&self) -> bool {
        false
    }

    /// The words behind `cdeck` with which one of its sessions goes on in that screen, for one that
    /// has it.
    fn goes_on_there(&self, _opened: &Opened) -> Option<Vec<String>> {
        None
    }

    /// Whether the log of its sessions names each command that it ran and each file that it changed.
    /// Of another one nothing is claimed about either.
    fn logs_its_work(&self) -> bool {
        false
    }

    /// Whether it signs in by itself: it works on logins of its own and never on an account of
    /// ours.
    fn signs_in(&self) -> bool {
        false
    }

    /// Where it keeps a record of its own of a session, whose lines the log then points into
    /// ([`Body::Seen`]) and does not copy.
    fn transcript(&self, _: &Opened, _: &Home, _: &Env) -> Option<PathBuf> {
        None
    }

    /// The event that a line of that record stands for.
    fn meaning(&self, _: &[u8]) -> Option<Body> {
        None
    }
}

/// A harness at work on one session. Dropping it ends its processes.
pub trait Running: Send {
    /// Whether an order could be carried out now, asked before it is in the log.
    fn can_take(&self, _: &Order) -> Result<(), Refused> {
        Ok(())
    }

    /// Whether `order` is a line that the harness answers itself, with [`Body::Shown`]; asked
    /// before the journal has it. `None`: it is an order like any other.
    fn command<'a>(&'a mut self, _: &'a Order) -> BoxFuture<'a, Option<Result<(), Refused>>> {
        Box::pin(ready(None))
    }

    /// An order that the journal has taken ([`Journal::take`]): a prompt or an answer is in the
    /// log already, so what is left is to act on it.
    fn order<'a>(&'a mut self, order: &'a Order) -> BoxFuture<'a, Result<(), Refused>>;

    /// Whether it still does something that the log does not show, such as a command in the
    /// background: its worker then stays.
    fn is_busy(&self) -> bool;

    /// Have a turn stand still where another process can go on with it from the log, or go on;
    /// whether it stands still. One that cannot is left to end.
    fn stands_still(&mut self, _wanted: bool) -> bool {
        false
    }
}

/// What a harness that is ready says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Ready {
    pub version: Option<String>,
    /// Who it is signed in as, where it keeps its own login.
    pub account: Option<String>,
}

/// What a harness can do in a place. Surfaces draw nothing that would not work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a question of its own"
)]
pub struct Can {
    pub steer: Steer,
    pub rewind: Rewind,
    pub asks: Asks,
    pub compact: bool,
    /// Whether it wakes by itself for what it left for later.
    pub wakes: bool,
    /// Whether it answers `/help` and what that lists itself, without a model.
    pub commands: bool,
    /// Whether the person can run a command of their own in it.
    pub runs: bool,
    pub gate: GateBy,
}

/// When something said during a turn is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Steer {
    AtNextTool,
    NextTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rewind {
    TalkAndFiles,
    Talk,
    /// In its own window.
    OnlyThere,
    No,
}

/// Which of its asks reach the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Asks {
    All,
    /// All but these, in words.
    Some(&'static str),
    OnlyThere,
}

/// Who judges its tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateBy {
    Us,
    Them,
}

/// What a harness is given to work with.
pub struct Start {
    pub journal: Arc<Journal>,
    /// The line to the daemon, for what it wants of other sessions.
    pub daemon: Daemon,
    pub live: Live,
    pub place: Place,
    pub models: Models,
    pub env: Env,
    /// This program, for the helpers it runs of itself.
    pub program: PathBuf,
}

/// Where models are reached: the daemon's router, with the ticket of this session.
#[derive(Debug, Clone, Default)]
pub struct Models {
    pub base: String,
    pub ticket: String,
    /// The daemon's socket, where there is no network to reach it by.
    pub socket: Option<PathBuf>,
    /// The account the session was started on.
    pub profile: Option<String>,
    /// The kind of session it is, where another one has started it: its role places its requests.
    pub agent: Option<String>,
}

impl Models {
    /// A client that goes to the daemon and nowhere else.
    #[must_use]
    pub fn client(&self) -> reqwest::Client {
        let client = web::to_the_daemon()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(5));
        #[cfg(unix)]
        let client = match &self.socket {
            Some(socket) => client.unix_socket(socket.clone()),
            None => client,
        };
        client.build().unwrap_or_default()
    }
}

/// Words as they come, before the event that holds them. Nobody has to listen, and nothing here
/// is kept: the event replaces it.
#[derive(Debug, Clone)]
pub struct Live(broadcast::Sender<Delta>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    /// The item that the finished event will carry.
    pub item: ItemId,
    #[serde(flatten)]
    pub of: DeltaOf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaOf {
    Text(String),
    Thinking(String),
    /// What came so far is void: the model is asked again.
    Again(String),
}

impl Default for Live {
    fn default() -> Self {
        Self(broadcast::channel(1024).0)
    }
}

impl Live {
    pub fn send(&self, delta: Delta) {
        let _ = self.0.send(delta);
    }

    #[must_use]
    pub fn follow(&self) -> broadcast::Receiver<Delta> {
        self.0.subscribe()
    }
}

/// The harness of a session that names none.
pub const DEFAULT: &str = "native";

static OWN: [&dyn Harness; 2] = [&claude_code::ClaudeCode, &crate::native::Native];

/// Every harness that is offered here, in this order.
#[must_use]
pub fn all() -> &'static [&'static dyn Harness] {
    static ALL: OnceLock<Vec<&'static dyn Harness>> = OnceLock::new();
    ALL.get_or_init(|| {
        let agents = agent::harnesses().iter().copied();
        OWN.iter().copied().chain(agents).collect()
    })
}

/// The names of those that work on an account of ours.
#[must_use]
pub fn for_accounts() -> Vec<&'static str> {
    let ours = OWN.iter().filter(|h| !h.signs_in());
    ours.map(|h| h.id()).collect()
}

/// The harness of that name, offered or not: a session may have been opened on it.
#[must_use]
pub fn find(id: &str) -> Option<&'static dyn Harness> {
    let own = OWN.iter().copied().find(|h| h.id() == id);
    own.or_else(|| agent::find(id))
}
