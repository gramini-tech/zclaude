//! What a project has taught, for a session whose loop is not ours: the rules that always hold and
//! the list of known facts as it starts, and every other rule when its subject comes up. Hooks of
//! ours hand it over, and nothing of Claude Code's own text or memory is touched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::Heard;
use crate::harness::claude_code::text;
use crate::harness::desk::{self, Call};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::native::boot::Places;
use crate::native::boot::taught::{Entry, Taught};
use crate::native::facts::told_in_channels;
use crate::native::opinion::rules::Book;
use crate::native::speaker::Speaker;
use crate::session::event::{self, Body};
use crate::session::fleet::Around;

/// The hook that Claude Code runs before a tool.
const BEFORE: &str = "PreToolUse";
/// The one before it reads what the person wrote.
const PROMPT: &str = "UserPromptSubmit";

/// What the model is to know with the next hook that it hears.
#[derive(Clone, Default)]
pub struct Noted(Arc<Mutex<Vec<String>>>);

impl Noted {
    pub fn add(&self, note: String) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(note);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Who speaks to the fleet for the session that is open, once that is on the deck.
#[derive(Clone, Default)]
pub struct Speaks(Arc<Mutex<Option<Speaker>>>);

impl Speaks {
    pub fn is(&self, who: Option<Speaker>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = who;
    }

    fn who(&self) -> Option<Speaker> {
        let who = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        who.clone()
    }

    async fn says(&self, call: Call) -> desk::Said {
        let who = self.who().ok_or(desk::GONE)?;
        who.called(call.fleet, call.input).await
    }

    /// What is around the session in the fleet, once it is on the deck.
    async fn around(&self) -> Option<Around> {
        let who = self.who()?;
        who.team.around(&who.journal.opened().id).await
    }
}

/// Hears the hooks and the calls to the fleet. What Claude Code waits for is answered here, in the task of
/// its call, however long the clerk has to read; the clerk is told of it.
pub struct Ear {
    home: Home,
    env: Env,
    clerk: mpsc::UnboundedSender<Heard>,
    noted: Noted,
    speaks: Speaks,
    /// What the project taught, for the session that is open.
    handed: Mutex<Option<Handed>>,
    /// What it was told of the channels, by their keys.
    heard: Mutex<BTreeMap<String, Value>>,
}

impl Ear {
    #[must_use]
    pub fn new(
        home: Home,
        env: Env,
        (noted, speaks): (Noted, Speaks),
        clerk: mpsc::UnboundedSender<Heard>,
    ) -> Self {
        Self {
            home,
            env,
            noted,
            speaks,
            clerk,
            handed: Mutex::new(None),
            heard: Mutex::default(),
        }
    }

    pub async fn hear(self: Arc<Self>, event: Value, mut stream: TcpStream) {
        if let Some(call) = desk::called(&event) {
            return desk::answer(&self.speaks.says(call).await, stream).await;
        }
        let kind = text(&event, "hook_event_name").to_owned();
        let ear = Arc::clone(&self);
        let heard = self.hears_of_channels(&kind, &event).await;
        let (event, told, answer) = blocking(move || {
            let mut told = ear.hand_over(&kind, &event);
            told.extend(heard);
            // Those are in the log already.
            let notes = if kind == BEFORE {
                ear.noted.take()
            } else {
                vec![]
            };
            let answer = answer(&kind, &told, notes);
            (event, told, answer)
        })
        .await;
        // The clerk first: what this hook lets go on must not be heard before it.
        if text(&event, "hook_event_name") == "PermissionRequest" {
            // That waits, for a person.
            let asks = Some(stream);
            let _ = self.clerk.send(Heard { event, told, asks });
        } else {
            let asks = None;
            let _ = self.clerk.send(Heard { event, told, asks });
            // Whoever does not listen any more goes on without it.
            let _ = stream.write_all(&answer).await;
        }
    }

    /// What is new in the channels of the fleet, for the main agent alone.
    async fn hears_of_channels(&self, kind: &str, event: &Value) -> Vec<Body> {
        let lock = || self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        if kind == "SessionStart" {
            lock().clear();
        }
        if ![PROMPT, BEFORE].contains(&kind) || !text(event, "agent_id").is_empty() {
            return vec![];
        }
        let around = self.speaks.around().await;
        let mut heard = lock();
        let news = told_in_channels(&heard, around.as_ref());
        heard.extend(news.iter().filter_map(|body| match body {
            Body::Told { key, value, .. } => Some((key.clone(), value.clone())),
            _ => None,
        }));
        news
    }

    /// What the project taught that the model is to know now.
    fn hand_over(&self, kind: &str, event: &Value) -> Vec<Body> {
        let mut handed = self.handed.lock().unwrap_or_else(PoisonError::into_inner);
        if kind == "SessionStart" {
            let cwd = PathBuf::from(text(event, "cwd"));
            let mut at = Places::of(&cwd, &self.home, &self.env);
            // The person agreed to the project in the profile that this session runs on, whose
            // folder is the one its record is in: `<folder>/projects/<project>/<id>.jsonl`.
            let folder = Path::new(text(event, "transcript_path")).ancestors().nth(3);
            let logins = folder.map(|folder| folder.join(".claude.json"));
            if let Some(logins) = logins.filter(|file| file.is_file()) {
                at.login_file = logins;
            }
            *handed = Handed::read(&at);
            return handed.as_mut().map_or(vec![], Handed::begin);
        }
        if kind != BEFORE {
            return vec![];
        }
        let handed = handed.as_mut();
        handed.map_or(vec![], |handed| handed.before(event))
    }
}

struct Handed {
    /// Said as a session starts, and again when it was folded up.
    first: Option<Body>,
    book: Book,
    root: PathBuf,
    /// What each agent of the session was told, by its id.
    told: BTreeMap<String, BTreeMap<String, Value>>,
}

impl Handed {
    /// `None` where there is nothing to hand over, or nobody has agreed to what the project
    /// brings along.
    fn read(at: &Places) -> Option<Self> {
        let mut taught = Taught::read(&at.own());
        // Nobody looks for a rule's sign there, so its text is told.
        taught.rules.append(&mut taught.silent);
        if (taught.rules.is_empty() && taught.memory.is_empty()) || !at.is_trusted() {
            return None;
        }
        let mut words = taught.applied("", &BTreeSet::new());
        let index = taught.index(&at.root);
        if !index.is_empty() {
            words.push_str("\n# What is known about this project\n\nEach line names a file: read it when its subject comes up.\n\n");
            words.push_str(&index);
        }
        let always = taught.rules.iter().filter(|r| r.when.is_none());
        let names: Vec<String> = always.map(Entry::place).collect();
        let first = (!words.trim().is_empty()).then(|| Body::Told {
            key: "taught".to_owned(),
            value: json!(names),
            text: words.trim().to_owned(),
            quoted: None,
        });
        Some(Self {
            first,
            book: Book::taught(&taught),
            root: at.root.clone(),
            told: BTreeMap::new(),
        })
    }

    /// As a session starts, or goes on with a new window: nothing was told yet.
    fn begin(&mut self) -> Vec<Body> {
        self.told.clear();
        self.first.iter().cloned().collect()
    }

    /// Before a tool runs.
    fn before(&mut self, event: &Value) -> Vec<Body> {
        let Some(call) = call_of(event) else {
            return vec![];
        };
        let agent = text(event, "agent_id").to_owned();
        let told = self.told.entry(agent).or_default();
        let cwd = Path::new(text(event, "cwd"));
        let bodies = self.book.told(&[call], cwd, &self.root, told);
        for body in &bodies {
            if let Body::Told { key, value, .. } = body {
                told.insert(key.clone(), value.clone());
            }
        }
        bodies
    }
}

/// The call as Native's own tools would have it.
fn call_of(event: &Value) -> Option<event::Call> {
    let input = event.get("tool_input")?;
    let (name, input) = match text(event, "tool_name") {
        "Bash" | "PowerShell" => ("shell", json!({ "run": text(input, "command") })),
        "NotebookEdit" => ("edit", json!({ "path": text(input, "notebook_path") })),
        "Edit" | "Write" | "MultiEdit" => ("edit", json!({ "path": text(input, "file_path") })),
        _ => return None,
    };
    Some(event::Call {
        id: text(event, "tool_use_id").into(),
        name: name.to_owned(),
        input,
    })
}

/// What the hook prints for the model to read; nothing when there is nothing to say.
fn answer(event: &str, bodies: &[Body], notes: Vec<String>) -> Vec<u8> {
    let words = bodies.iter().filter_map(|body| match body {
        Body::Told { text, .. } => Some(text.clone()),
        _ => None,
    });
    let words: Vec<String> = words.chain(notes).collect();
    if words.is_empty() {
        return vec![];
    }
    let said = json!({
        "hookEventName": event,
        "additionalContext": words.join("\n\n"),
    });
    json!({ "hookSpecificOutput": said })
        .to_string()
        .into_bytes()
}
