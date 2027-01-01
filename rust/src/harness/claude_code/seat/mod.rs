//! Claude Code as a person runs it, in their terminal or their editor, as a session like any
//! other. The process that launched it writes the session's log and takes its orders: what
//! happened is read from the record that Claude Code keeps, hooks of ours say when a turn ends and
//! hold each permission until somebody answers, and what is said from elsewhere is typed into its
//! box. Its own screen, settings and hooks stay as they are, and without any of this it runs on.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};

use crate::harness::Place;
use crate::harness::claude_code::fleet;
use crate::harness::desk::VAR;
use crate::model::door::{self, Door};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store;
use crate::session::event::Body;
use crate::session::order::Refused;

mod clerk;
mod handed;
mod sitting;

use clerk::Desk;
use handed::{Ear, Noted, Speaks};

pub use super::screen::input;

/// The hooks we need, with the seconds each may take and the tools it is for. A permission waits
/// as long as a person does.
const HOOKS: [(&str, u32, &str); 7] = [
    ("SessionStart", 10, ""),
    ("UserPromptSubmit", 5, ""),
    ("SessionEnd", 5, ""),
    ("Stop", 10, ""),
    ("StopFailure", 10, ""),
    ("PermissionRequest", 86400, ""),
    (
        "PreToolUse",
        5,
        "Bash|PowerShell|Edit|Write|MultiEdit|NotebookEdit",
    ),
];
/// How long the last events may take to reach whoever watches.
const LEAVES: Duration = Duration::from_secs(4);

pub(super) const WRITING: &str =
    "Somebody is writing there now. Say it again when the line is empty.";
const ASKING: &str = "It is starting there, or asks something that only its own window shows.";

/// What its input box holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Free,
    /// Words that somebody has not sent.
    Holds(String),
    /// A question of its own stands in place of the box.
    Asks(Dialog),
    /// There is none now: it is starting, or shows something else.
    Away,
}

/// A question with numbered answers, as its window shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    /// What stands above the answers.
    pub words: String,
    /// The mark is on the first answer, and that is a plain "Yes".
    pub is_yes: bool,
}

/// What can be done where it runs.
pub trait Hands: Send + Sync {
    fn place(&self) -> Place;

    fn input(&self) -> Input;

    /// Whether something can be typed there now, and why not.
    fn has_room(&self) -> Result<(), Refused> {
        let why = match self.input() {
            Input::Free => return Ok(()),
            Input::Holds(_) => WRITING,
            Input::Asks(_) | Input::Away => ASKING,
        };
        Err(Refused::Cannot(why.to_owned()))
    }

    /// Give it words to act on: typed and sent in a terminal, a line of its protocol in an
    /// editor. `false`: it could not be done now.
    fn tell(&self, words: &str) -> bool;

    /// Press keys, where there are any.
    fn press(&self, keys: &'static [u8]);

    /// Press keys on this question. `false`: it does not stand there as it was read.
    fn settle(&self, on: &Dialog, keys: &'static [u8]) -> bool;
}

/// What a hook said.
struct Heard {
    event: Value,
    /// What the model was told in answer.
    told: Vec<Body>,
    /// The way to answer, where that waits for a person.
    asks: Option<TcpStream>,
}

/// A place at the deck, made before Claude Code is started and taken when it runs.
pub struct Seat {
    /// The program around it has none of its own.
    runtime: Runtime,
    door: Door,
    hooked: mpsc::UnboundedReceiver<Heard>,
    plugin: PathBuf,
    /// This one.
    program: PathBuf,
    home: Home,
    env: Env,
    profile: String,
    noted: Noted,
    speaks: Speaks,
}

impl Seat {
    /// `program` is this one, for the hooks to run.
    pub fn new(home: &Home, env: &Env, program: &Path, profile: &str) -> std::io::Result<Self> {
        let plugin = home.root().join("harness").join("claude-code");
        write_plugin(&plugin, program)?;
        let (tell, hooked) = mpsc::unbounded_channel();
        let noted = Noted::default();
        let speaks = Speaks::default();
        let ear = Ear::new(
            home.clone(),
            env.clone(),
            (noted.clone(), speaks.clone()),
            tell,
        );
        let ear = Arc::new(ear);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let door = {
            let _within = runtime.enter();
            Door::open(move |what, stream| Arc::clone(&ear).hear(what, stream))?
        };
        Ok(Self {
            runtime,
            door,
            hooked,
            plugin,
            program: program.to_owned(),
            home: home.clone(),
            env: env.clone(),
            profile: profile.to_owned(),
            noted,
            speaks,
        })
    }

    /// What Claude Code is started with, ahead of what the person asked for.
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        let plugin = self.plugin.to_string_lossy().into_owned();
        let flags = fleet::flags(&self.home, &self.program);
        [vec!["--plugin-dir".to_owned(), plugin], flags.to_vec()].concat()
    }

    #[must_use]
    pub fn var(&self) -> (String, String) {
        (VAR.to_owned(), self.door.address())
    }

    /// Take the seat, with the hands to work there.
    #[must_use]
    pub fn take(self, hands: Arc<dyn Hands>) -> Taken {
        let (leave, left) = oneshot::channel();
        let Self {
            runtime,
            door,
            hooked,
            home,
            env,
            profile,
            noted,
            speaks,
            ..
        } = self;
        let (orders, ordered) = mpsc::unbounded_channel();
        let desk = Desk {
            home,
            env,
            profile,
            hands,
            orders,
            noted,
            speaks,
        };
        let thread = std::thread::spawn(move || {
            runtime.block_on(clerk::work(desk, hooked, ordered, left));
            drop(door);
            runtime.shutdown_background();
        });
        Taken { leave, thread }
    }
}

/// A seat somebody is at.
pub struct Taken {
    leave: oneshot::Sender<()>,
    thread: JoinHandle<()>,
}

impl Taken {
    /// Claude Code ended: close the session's turn and let go of its log.
    pub fn leave(self) {
        let _ = self.leave.send(());
        let by = std::time::Instant::now() + LEAVES;
        while !self.thread.is_finished() && std::time::Instant::now() < by {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The hooks as a plugin of their own, so that no settings file of the person's is touched.
fn write_plugin(folder: &Path, program: &Path) -> std::io::Result<()> {
    let command = format!("{} hook", quoted(&program.to_string_lossy()));
    let hooks: serde_json::Map<String, Value> = HOOKS
        .iter()
        .map(|(event, seconds, tools)| {
            let hook = json!({ "type": "command", "command": command, "timeout": seconds });
            // An empty matcher is every tool, and events without tools do not read it.
            let group = json!({ "matcher": tools, "hooks": [hook] });
            ((*event).to_owned(), json!([group]))
        })
        .collect();
    let about = json!({
        "name": "cdeck",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Shows this session on the deck and takes answers from there.",
    });
    for (path, value) in [
        (folder.join(".claude-plugin").join("plugin.json"), about),
        (
            folder.join("hooks").join("hooks.json"),
            json!({ "hooks": hooks }),
        ),
    ] {
        // Another session may be reading it: it changes only when it says something else.
        if !matches!(store::read_json(&path), store::Read::Json(there) if there == value) {
            store::write_json_atomic(&path, &value, 0o600)?;
        }
    }
    Ok(())
}

/// For the shell that runs hooks, which is a Unix one on every system.
fn quoted(path: &str) -> String {
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// `cdeck hook`: what a hook of ours runs. It hands over what it is given and prints the answer;
/// with nobody there it says nothing, and Claude Code goes on as if there were no hook.
pub fn hook() -> ExitCode {
    let given = std::io::read_to_string(std::io::stdin()).unwrap_or_default();
    if let Ok(at) = std::env::var(VAR)
        && let Ok(what) = serde_json::from_str(&given)
        && let Ok(said) = door::call(&at, what)
    {
        let _ = std::io::stdout().write_all(&said);
    }
    ExitCode::SUCCESS
}
