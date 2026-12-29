//! Questions to a language server, and what it says without being asked.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot};

use super::wire;

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What it said last about the errors of a file.
#[derive(Debug, Clone)]
struct Said {
    /// The version of the file that this is about, where it says so.
    version: Option<i64>,
    errors: Vec<Value>,
}

type Waiting = HashMap<u64, oneshot::Sender<Option<Value>>>;

/// What was heard from it.
pub struct Heard {
    /// Who waits for which answer; `None` once it is gone.
    waiting: Mutex<Option<Waiting>>,
    /// What the person has set for it.
    settings: Value,
    /// The long work that it is at, such as reading the project.
    busy: Mutex<HashSet<String>>,
    said: Mutex<HashMap<String, Said>>,
    news: Notify,
}

impl Heard {
    fn new(settings: Value) -> Self {
        Self {
            waiting: Mutex::new(Some(HashMap::new())),
            settings,
            busy: Mutex::default(),
            said: Mutex::default(),
            news: Notify::new(),
        }
    }

    /// Take a message; what to answer.
    fn take(&self, message: &Value) -> Option<Value> {
        let id = message.get("id");
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            self.answered(id?.as_u64()?, message);
            return None;
        };
        let about = message.get("params").unwrap_or(&Value::Null);
        if let Some(id) = id {
            return Some(self.asked(method, about, id));
        }
        self.told(method, about);
        None
    }

    fn answered(&self, id: u64, message: &Value) {
        let to = locked(&self.waiting)
            .as_mut()
            .and_then(|all| all.remove(&id));
        if let Some(to) = to {
            let _ = to.send(message.get("result").cloned());
        }
    }

    /// Something that it wants to know, or that it says will be so.
    fn asked(&self, method: &str, about: &Value, id: &Value) -> Value {
        let result = match method {
            "workspace/configuration" => self.set_for(about),
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create"
            | "workspace/diagnostic/refresh" => Value::Null,
            _ => {
                return json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": -32601, "message": "cdeck does not offer that",
                } });
            }
        };
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    /// The settings of each section that it names.
    fn set_for(&self, about: &Value) -> Value {
        let wanted = about.get("items").and_then(Value::as_array);
        let one = |item: &Value| {
            let section = item.get("section").and_then(Value::as_str);
            let path = section.map_or_else(String::new, |s| format!("/{}", s.replace('.', "/")));
            self.settings.pointer(&path).cloned().unwrap_or_default()
        };
        wanted.into_iter().flatten().map(one).collect()
    }

    fn told(&self, method: &str, about: &Value) {
        match method {
            "$/progress" => self.is_at(about),
            "textDocument/publishDiagnostics" => self.found(about),
            _ => {}
        }
    }

    fn is_at(&self, about: &Value) {
        let token = about.get("token").map(Value::to_string).unwrap_or_default();
        match about.pointer("/value/kind").and_then(Value::as_str) {
            Some("begin") => {
                locked(&self.busy).insert(token);
            }
            Some("end") => {
                locked(&self.busy).remove(&token);
            }
            _ => {}
        }
    }

    fn found(&self, about: &Value) {
        let Some(uri) = about.get("uri").and_then(Value::as_str) else {
            return;
        };
        let all = about.get("diagnostics").and_then(Value::as_array);
        let said = Said {
            version: about.get("version").and_then(Value::as_i64),
            errors: all.cloned().unwrap_or_default(),
        };
        locked(&self.said).insert(uri.to_owned(), said);
        self.news.notify_waiters();
    }
}

/// A server that is spoken to. It ends when this is gone.
pub struct Talk {
    say: UnboundedSender<Value>,
    heard: Arc<Heard>,
    next: AtomicU64,
}

impl Talk {
    /// Speak to what reads `to` and writes `from`.
    pub fn over(
        from: impl AsyncRead + Send + Unpin + 'static,
        to: impl AsyncWrite + Send + Unpin + 'static,
        settings: Value,
    ) -> Self {
        let (say, to_say) = unbounded_channel();
        let heard = Arc::new(Heard::new(settings));
        tokio::spawn(wire::write(to_say, to));
        tokio::spawn(hear(from, Arc::clone(&heard), say.downgrade()));
        Self {
            say,
            heard,
            next: AtomicU64::new(1),
        }
    }

    pub fn is_gone(&self) -> bool {
        locked(&self.heard.waiting).is_none()
    }

    /// Whether it is at something long, during which it knows only half.
    pub fn is_busy(&self) -> bool {
        !locked(&self.heard.busy).is_empty()
    }

    pub fn tell(&self, method: &str, about: &Value) {
        // That it is gone is seen by whoever asks it something.
        let _ = self
            .say
            .send(json!({ "jsonrpc": "2.0", "method": method, "params": about }));
    }

    /// Its answer; `None` where it is gone, has none, or takes longer than `limit`.
    pub async fn ask(&self, method: &str, about: &Value, limit: Duration) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (to, answer) = oneshot::channel();
        locked(&self.heard.waiting).as_mut()?.insert(id, to);
        let _asked = Asked { talk: self, id };
        let _ = self
            .say
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": about }));
        tokio::time::timeout(limit, answer).await.ok()?.ok()?
    }

    /// Nothing that it has said of this file counts any more.
    pub fn forget(&self, uri: &str) {
        locked(&self.heard.said).remove(uri);
    }

    /// What it says of its own accord about this version of a file.
    pub async fn said_of(&self, uri: &str, version: i64) -> Vec<Value> {
        loop {
            let news = self.heard.news.notified();
            let said = locked(&self.heard.said).get(uri).cloned();
            if let Some(said) = said.filter(|said| said.version.is_none_or(|of| of == version)) {
                return said.errors;
            }
            news.await;
        }
    }
}

/// A question without an answer yet. When nobody waits any more, the server hears so.
struct Asked<'a> {
    talk: &'a Talk,
    id: u64,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let waited = locked(&self.talk.heard.waiting)
            .as_mut()
            .and_then(|all| all.remove(&self.id));
        if waited.is_some() {
            self.talk.tell("$/cancelRequest", &json!({ "id": self.id }));
        }
    }
}

/// Take what it says, until it ends.
async fn hear(from: impl AsyncRead + Unpin, heard: Arc<Heard>, say: WeakUnboundedSender<Value>) {
    wire::each(from, |message| {
        if let (Some(answer), Some(say)) = (heard.take(&message), say.upgrade()) {
            let _ = say.send(answer);
        }
    })
    .await;
    locked(&heard.waiting).take();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_hears_answers_questions_and_what_the_server_is_at() {
        let heard = Heard::new(json!({ "go": { "tags": "x" } }));
        let (to, answer) = oneshot::channel();
        locked(&heard.waiting).as_mut().unwrap().insert(4, to);
        assert_eq!(heard.take(&json!({ "id": 4, "result": [1] })), None);
        assert_eq!(answer.await.unwrap(), Some(json!([1])));
        let asks = |method: &str| {
            json!({ "id": "q", "method": method, "params": {
            "items": [{ "section": "go.tags" }, { "section": "rust" }, {}] } })
        };
        let set = heard.take(&asks("workspace/configuration")).unwrap();
        assert_eq!(
            set.get("result"),
            Some(&json!(["x", null, { "go": { "tags": "x" } }]))
        );
        let no = heard.take(&asks("workspace/applyEdit")).unwrap();
        assert_eq!(no.pointer("/error/code"), Some(&json!(-32601)));
        let at = |kind: &str| json!({ "method": "$/progress", "params": { "token": 1, "value": { "kind": kind } } });
        heard.take(&at("begin"));
        assert_eq!(locked(&heard.busy).len(), 1);
        heard.take(&at("end"));
        assert!(locked(&heard.busy).is_empty());
    }

    #[tokio::test]
    async fn whoever_asks_one_that_is_gone_or_silent_hears_nothing_in_time() {
        let (ours, theirs) = tokio::io::duplex(1024);
        let (from, to) = tokio::io::split(ours);
        let talk = Talk::over(from, to, Value::Null);
        let limit = Duration::from_millis(20);
        assert_eq!(talk.ask("a", &json!({}), limit).await, None);
        assert!(!talk.is_gone());
        drop(theirs);
        assert_eq!(
            talk.ask("a", &json!({}), Duration::from_secs(5)).await,
            None
        );
        assert!(talk.is_gone());
    }
}
