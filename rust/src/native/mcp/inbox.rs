//! What a server says, whichever way it comes: answers to those who wait for them, questions of
//! its own, and word that what it offers has changed.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot};
use url::Url;

use super::{McpError, locked};

pub type Said = Result<Value, McpError>;

pub struct Inbox {
    /// Who waits for which answer; `None` once the server is gone.
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Said>>>>,
    ask: UnboundedSender<Value>,
    /// What it asks the person, for a call that runs to pass on.
    questions: tokio::sync::Mutex<UnboundedReceiver<Value>>,
    /// Told when its tools, prompts or resources are others than before.
    pub changed: Notify,
    /// The project's folder, as an address.
    root: Value,
}

impl Inbox {
    #[must_use]
    pub fn new(folder: &std::path::Path) -> Self {
        let (ask, questions) = unbounded_channel();
        let at = Url::from_directory_path(folder).map_or_else(|()| String::new(), String::from);
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        Self {
            waiting: Mutex::new(Some(HashMap::new())),
            ask,
            questions: tokio::sync::Mutex::new(questions),
            changed: Notify::new(),
            root: json!({ "roots": [{ "uri": at, "name": name }] }),
        }
    }

    /// Wait for the answer to `id`; `None` when the server is gone.
    pub fn wait(&self, id: u64) -> Option<oneshot::Receiver<Said>> {
        let (to, answer) = oneshot::channel();
        locked(&self.waiting).as_mut()?.insert(id, to);
        Some(answer)
    }

    /// Nobody waits for it any more; whether somebody did.
    pub fn forget(&self, id: u64) -> bool {
        let mut waiting = locked(&self.waiting);
        waiting.as_mut().and_then(|all| all.remove(&id)).is_some()
    }

    /// The server is gone: whoever still waits hears that nobody will answer.
    pub fn close(&self) {
        locked(&self.waiting).take();
    }

    pub fn is_closed(&self) -> bool {
        locked(&self.waiting).is_none()
    }

    /// The next thing that it asks the person.
    pub async fn question(&self) -> Value {
        match self.questions.lock().await.recv().await {
            Some(question) => question,
            // The sender lives as long as this does.
            None => std::future::pending().await,
        }
    }

    /// What it hears who asks for the folders that this is about.
    pub fn root(&self) -> Value {
        self.root.clone()
    }

    /// Take a body that is one message or a list of them; what to answer at once. `asked` is
    /// the request that it came back for.
    pub fn take(&self, text: &[u8], asked: Option<u64>) -> Vec<Value> {
        match serde_json::from_slice::<Value>(text) {
            Ok(Value::Array(all)) => all.iter().filter_map(|m| self.one(m, asked)).collect(),
            Ok(one) => self.one(&one, asked).into_iter().collect(),
            Err(_) => vec![],
        }
    }

    fn one(&self, message: &Value, asked: Option<u64>) -> Option<Value> {
        let id = message.get("id").filter(|id| !id.is_null());
        if let Some(method) = message.get("method").and_then(Value::as_str) {
            let Some(id) = id else {
                self.told(method);
                return None;
            };
            return self.called(method, id, message);
        }
        // An error about a message that could not be read has no id.
        let of = id.map_or(asked, Value::as_u64)?;
        let result = match message.get("error") {
            None => Ok(message.get("result").cloned().unwrap_or_default()),
            Some(error) => Err(McpError::Said {
                code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("it reported an error")
                    .to_owned(),
            }),
        };
        let to = locked(&self.waiting)
            .as_mut()
            .and_then(|all| all.remove(&of));
        if let Some(to) = to {
            let _ = to.send(result);
        }
        None
    }

    /// A request of the server's own.
    fn called(&self, method: &str, id: &Value, message: &Value) -> Option<Value> {
        let result = match method {
            "ping" => Value::Object(Map::new()),
            "roots/list" => self.root(),
            "elicitation/create" => {
                let _ = self.ask.send(message.clone());
                return None;
            }
            _ => {
                return Some(json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": -32601, "message": "cdeck does not offer that",
                } }));
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn told(&self, method: &str) {
        if method.starts_with("notifications/") && method.ends_with("/list_changed") {
            self.changed.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_message_reaches_whoever_it_is_for() {
        let inbox = Inbox::new(std::path::Path::new("/work/shop"));
        let mut first = inbox.wait(7).unwrap();
        let mut second = inbox.wait(8).unwrap();
        let none: Vec<Value> = vec![];
        assert_eq!(
            inbox.take(br#"[{"id":7,"result":{"a":1}},{"id":9,"result":{}}]"#, None),
            none
        );
        assert_eq!(first.try_recv().unwrap().unwrap(), json!({ "a": 1 }));
        // It could not read what was sent, so it does not say what this is about.
        inbox.take(
            br#"{"id":null,"error":{"code":-1,"message":"no"}}"#,
            Some(8),
        );
        assert!(matches!(
            second.try_recv().unwrap(),
            Err(McpError::Said { code: -1, .. })
        ));

        let answers = inbox.take(
            br#"[{"id":"r","method":"roots/list"},{"id":1,"method":"ping"},{"id":2,"method":"sampling/createMessage"}]"#,
            None,
        );
        assert_eq!(answers[0]["result"]["roots"][0]["name"], "shop");
        assert_eq!(answers[1]["result"], json!({}));
        assert_eq!(answers[2]["error"]["code"], -32601);

        inbox.take(
            br#"{"id":3,"method":"elicitation/create","params":{}}"#,
            None,
        );
        assert_eq!(inbox.question().await["id"], 3);
        inbox.take(br#"{"method":"notifications/tools/list_changed"}"#, None);
        inbox.changed.notified().await;
        inbox.close();
        assert!(inbox.wait(10).is_none() && inbox.is_closed());
    }
}
