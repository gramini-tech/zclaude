//! `cdeck acp`: a cdeck session inside any editor that speaks the Agent Client Protocol. The
//! editor starts this program and talks to it over standard input and output; the session is one
//! like any other, so it is on the deck, can be answered elsewhere, and goes on when the editor
//! is closed.

mod asks;
mod bridge;
mod said;
pub mod setup;
#[cfg(test)]
mod tests;
mod updates;
mod wire;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::api::{ApiError, Client};
use crate::model::cli::{Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ask::Ask;
use crate::session::ground::Ground;
use crate::session::ids::SessionId;
use bridge::Bridge;
use wire::{Fail, Wire};

/// The version of the protocol spoken here.
const PROTOCOL: u64 = 1;
/// Where this talks from, as a session's log names it.
const AT: &str = "editor";
/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);
/// How often the questions of children at work are looked for.
const CHILDREN: Duration = Duration::from_secs(3);

/// A way to the daemon, made anew for every use: it may have restarted on another port.
pub(crate) type Dial = Arc<dyn Fn() -> Result<Client, ApiError> + Send + Sync>;

struct Editor {
    dial: Dial,
    wire: Arc<Wire>,
    /// What every new session is opened with: the account, the harness, the model's strength.
    start: Value,
    /// Whether the editor shows forms.
    forms: Mutex<bool>,
    open: Mutex<HashMap<String, Arc<Bridge>>>,
}

/// `cdeck acp [--on harness] [--account profile] [--tier t]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let home = Home::from_env(env)
        .map_err(|error| crate::model::cli::CliError::internal(error.to_string()))?;
    // The editor waits for the first answer a few seconds only; the daemon may take longer.
    let (at, person) = (home.clone(), env.clone());
    let starting = std::thread::spawn(move || {
        let _ = crate::launch::ensure_router(&at, &person, START);
    });
    let started = Mutex::new(Some(starting));
    let dial: Dial = Arc::new(move || {
        let starting = started
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(starting) = starting {
            let _ = starting.join();
        }
        Client::connect(&home)
    });
    let start = json!({
        "harness": parsed.value("on"), "profile": parsed.value("profile"),
        "tier": parsed.value("tier"),
    });
    serve(
        dial,
        start,
        std::io::stdin().lock(),
        Box::new(std::io::stdout()),
    );
    Ok(exit::OK)
}

/// Serve one editor until it closes its end. The sessions go on without it.
pub(crate) fn serve(dial: Dial, start: Value, input: impl BufRead, out: Box<dyn Write + Send>) {
    let editor = Arc::new(Editor {
        dial,
        wire: Arc::new(Wire::new(out)),
        start,
        forms: Mutex::new(false),
        open: Mutex::default(),
    });
    let watcher = Arc::downgrade(&editor);
    std::thread::spawn(move || {
        while let Some(editor) = watcher.upgrade() {
            editor.look_after_children();
            drop(editor);
            std::thread::sleep(CHILDREN);
        }
    });
    for line in input.lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                editor.wire.garbled(&error.to_string());
                continue;
            }
        };
        editor.hear(&message);
    }
}

fn text<'a>(params: &'a Value, key: &str) -> &'a str {
    params.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl Editor {
    fn hear(self: &Arc<Self>, message: &Value) {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return self.wire.settle(message);
        };
        let method = method.to_owned();
        let params = message.get("params").cloned().unwrap_or_default();
        let Some(id) = message.get("id").cloned() else {
            return self.told(&method, &params);
        };
        if method == "initialize" {
            return self.wire.answer(&id, Ok(self.initialize(&params)));
        }
        // Each on a thread of its own: a prompt takes as long as its turn, and is called off
        // meanwhile.
        let editor = Arc::clone(self);
        std::thread::spawn(move || {
            if method == "session/prompt" {
                let done = editor
                    .session(&params)
                    .and_then(|s| s.prompt(&id, params.get("prompt").unwrap_or(&Value::Null)));
                if let Err(fail) = done {
                    editor.wire.answer(&id, Err(fail));
                }
                return;
            }
            let answer = editor.answer(&method, &params);
            let is_opened = answer.is_ok()
                && ["session/new", "session/load", "session/resume"].contains(&method.as_str());
            let opened = answer
                .as_ref()
                .ok()
                .and_then(|a| a.get("sessionId"))
                .or_else(|| params.get("sessionId"))
                .and_then(Value::as_str)
                .and_then(|id| editor.open().get(id).cloned());
            editor.wire.answer(&id, answer);
            // An editor knows the session only once it has the answer.
            if let Some(opened) = opened.filter(|_| is_opened) {
                opened.tell_commands();
            }
        });
    }

    /// Something the editor tells and wants no answer to.
    fn told(self: &Arc<Self>, method: &str, params: &Value) {
        let (of, request) = match method {
            "session/cancel" => (self.session(params).ok().into_iter().collect(), None),
            "$/cancel_request" => (
                self.open().values().cloned().collect::<Vec<_>>(),
                params.get("requestId").cloned(),
            ),
            _ => return,
        };
        std::thread::spawn(move || {
            for session in of {
                session.cancel(request.as_ref());
            }
        });
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, Arc<Bridge>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self, params: &Value) -> Result<Arc<Bridge>, Fail> {
        let id = text(params, "sessionId");
        self.open()
            .get(id)
            .cloned()
            .ok_or_else(|| Fail::invalid(format!("The session {id:?} is not open here.")))
    }

    fn initialize(&self, params: &Value) -> Value {
        let forms = params
            .pointer("/clientCapabilities/elicitation/form")
            .is_some_and(|form| !form.is_null());
        *self.forms.lock().unwrap_or_else(PoisonError::into_inner) = forms;
        json!({
            "protocolVersion": PROTOCOL,
            "agentInfo": {
                "name": "cdeck", "title": "cdeck", "version": env!("CARGO_PKG_VERSION"),
            },
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": { "image": true, "embeddedContext": true },
                "sessionCapabilities": {
                    "list": {}, "resume": {}, "close": {}, "delete": {},
                },
            },
            // Accounts are the daemon's; what one needs is said when it is used.
            "authMethods": [],
        })
    }

    fn answer(&self, method: &str, params: &Value) -> Result<Value, Fail> {
        let client = || (self.dial)().map_err(Fail::from);
        match method {
            "authenticate" => Ok(json!({})),
            "session/new" => {
                let id = SessionId::fresh();
                client()?.post("sessions", &opening(&self.start, &id, params))?;
                let bridge = self.follow(id.clone(), params, false)?;
                Ok(json!({ "sessionId": id, "configOptions": bridge.settings() }))
            }
            "session/load" | "session/resume" => {
                let id = SessionId::from(text(params, "sessionId"));
                let bridge = self.follow(id, params, method == "session/load")?;
                Ok(json!({ "configOptions": bridge.settings() }))
            }
            "session/list" => {
                let cwd = params.get("cwd").and_then(Value::as_str);
                let listed = client()?.get("sessions")?;
                Ok(json!({ "sessions": sessions(&listed, cwd) }))
            }
            "session/set_config_option" => {
                let value = text(params, "value");
                let all = self.session(params)?.set(text(params, "configId"), value)?;
                Ok(json!({ "configOptions": all }))
            }
            "session/close" => {
                let session = self.session(params)?;
                session.cancel(None);
                self.leave(&session.id);
                Ok(json!({}))
            }
            "session/delete" => {
                let id = SessionId::from(text(params, "sessionId"));
                self.leave(&id);
                match client()?.delete(&format!("sessions/{id}")) {
                    // Gone already is what was asked for.
                    Err(error) if error.kind != crate::model::api::ErrorKind::NotFound => {
                        Err(error.into())
                    }
                    _ => Ok(json!({})),
                }
            }
            other => Err(Fail::unknown(other)),
        }
    }

    fn leave(&self, id: &SessionId) {
        if let Some(session) = self.open().remove(id.as_str()) {
            session.close();
        }
    }

    fn follow(&self, id: SessionId, params: &Value, replays: bool) -> Result<Arc<Bridge>, Fail> {
        // Opened once more, it is read anew.
        self.leave(&id);
        let forms = *self.forms.lock().unwrap_or_else(PoisonError::into_inner);
        let ways = (Arc::clone(&self.dial), Arc::clone(&self.wire));
        let bridge = Bridge::open(id, Path::new(text(params, "cwd")), ways, forms, replays)?;
        self.open()
            .insert(bridge.id.as_str().to_owned(), Arc::clone(&bridge));
        Ok(bridge)
    }

    /// The questions of children, for the sessions that have some at work.
    fn look_after_children(&self) {
        let parents: Vec<Arc<Bridge>> = self
            .open()
            .values()
            .filter(|session| session.has_children())
            .cloned()
            .collect();
        if parents.is_empty() {
            return;
        }
        let Ok(listed) = (self.dial)().and_then(|client| client.get("sessions")) else {
            return;
        };
        for parent in parents {
            parent.children_ask(asked_below(&listed, &parent.id));
        }
    }
}

fn teams(listed: &Value) -> impl Iterator<Item = &Value> {
    let teams = listed.get("teams").and_then(Value::as_array);
    teams.into_iter().flatten()
}

/// What the children of `root` ask and has no answer.
fn asked_below(listed: &Value, root: &SessionId) -> Vec<(SessionId, Ask)> {
    let mut found = Vec::new();
    for row in teams(listed) {
        let at = |at: &str| row.pointer(at).and_then(Value::as_str).unwrap_or_default();
        let id = at("/opened/id");
        if at("/opened/root") != root.as_str() || id == root.as_str() {
            continue;
        }
        let asks = row.pointer("/now/asks").and_then(Value::as_array);
        for ask in asks.into_iter().flatten() {
            if let Ok(ask) = serde_json::from_value(ask.clone()) {
                found.push((id.into(), ask));
            }
        }
    }
    found
}

/// What opens a new session in the editor's folder.
fn opening(start: &Value, id: &SessionId, params: &Value) -> Value {
    let mut open = start.clone();
    if let Some(open) = open.as_object_mut() {
        let ground = Ground::at(Path::new(text(params, "cwd")));
        open.insert("id".to_owned(), json!(id));
        open.insert("ground".to_owned(), json!(ground));
    }
    open
}

/// The sessions a person can go on with, `cwd`'s alone where one is named.
fn sessions(listed: &Value, cwd: Option<&str>) -> Vec<Value> {
    teams(listed)
        .filter_map(|row| {
            let opened = row.get("opened")?;
            let at = opened.get("cwd")?.as_str()?;
            let is_child = opened.get("parent").is_some_and(|parent| !parent.is_null());
            if is_child || cwd.is_some_and(|cwd| Path::new(cwd) != Path::new(at)) {
                return None;
            }
            let title = row.pointer("/now/title").and_then(Value::as_str);
            let title = title.filter(|title| !title.is_empty())?;
            let ms = row.pointer("/now/at_ms").and_then(Value::as_i64);
            Some(json!({
                "sessionId": opened.get("id")?, "cwd": at, "title": title,
                "updatedAt": ms.map(crate::model::time::iso),
            }))
        })
        .collect()
}
