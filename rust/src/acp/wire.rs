//! The line between an editor and this program: a JSON-RPC message a line, both ways. Whatever
//! else this process has to say never goes here.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use crate::model::api::{ApiError, ErrorKind};
use crate::session::event::Fault;
use crate::session::ids::SessionId;

const PARSE: i64 = -32700;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID: i64 = -32602;
const INTERNAL: i64 = -32603;
const NOT_FOUND: i64 = -32002;

/// Why a request of the editor's was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fail {
    pub code: i64,
    pub message: String,
}

impl Fail {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: INVALID,
            message: message.into(),
        }
    }

    pub fn unknown(method: &str) -> Self {
        Self {
            code: METHOD_NOT_FOUND,
            message: format!("cdeck does not know `{method}`"),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: INTERNAL,
            message: message.into(),
        }
    }
}

/// What went wrong and what to do, in one message: an editor shows no more than that.
fn with_next(what: &str, next: &str) -> String {
    if next.is_empty() {
        what.to_owned()
    } else {
        format!("{what} {next}")
    }
}

impl From<ApiError> for Fail {
    fn from(error: ApiError) -> Self {
        Self {
            code: match error.kind {
                ErrorKind::NotFound => NOT_FOUND,
                ErrorKind::Invalid => INVALID,
                _ => INTERNAL,
            },
            message: with_next(&error.message, error.hint.as_deref().unwrap_or_default()),
        }
    }
}

impl From<&Fault> for Fail {
    fn from(fault: &Fault) -> Self {
        Self::internal(with_next(&fault.what, &fault.next))
    }
}

/// What came of a request to the editor: its answer, or `None` where it has none.
pub(super) type Settled = Option<Value>;

pub(super) struct Wire {
    out: Mutex<Box<dyn Write + Send>>,
    next: AtomicU64,
    open: Mutex<HashMap<u64, Sender<Settled>>>,
}

impl Wire {
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            out: Mutex::new(out),
            next: AtomicU64::new(1),
            open: Mutex::default(),
        }
    }

    fn send(&self, message: &Value) {
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        // An editor that is gone closes our input too, which ends this process.
        let _ = writeln!(out, "{message}").and_then(|()| out.flush());
    }

    pub fn answer(&self, id: &Value, result: Result<Value, Fail>) {
        self.send(&match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(fail) => json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": fail.code, "message": fail.message },
            }),
        });
    }

    pub fn garbled(&self, why: &str) {
        let fail = Fail {
            code: PARSE,
            message: format!("that line is not JSON: {why}"),
        };
        self.answer(&Value::Null, Err(fail));
    }

    pub fn update(&self, session: &SessionId, update: &Value) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update },
        }));
    }

    /// Ask the editor something; its answer arrives at the receiver.
    pub fn ask(&self, method: &str, params: &Value) -> (u64, Receiver<Settled>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answered, answer) = channel();
        self.open().insert(id, answered);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        (id, answer)
    }

    /// The editor answers a request of ours.
    pub fn settle(&self, message: &Value) {
        let id = message.get("id").and_then(Value::as_u64);
        let waiting = id.and_then(|id| self.open().remove(&id));
        if let Some(waiting) = waiting {
            let _ = waiting.send(message.get("result").cloned());
        }
    }

    /// The answer came from elsewhere: whoever waits for the editor's gets nothing.
    pub fn withdraw(&self, id: u64) {
        if self.open().remove(&id).is_some() {
            self.send(&json!({
                "jsonrpc": "2.0", "method": "$/cancel_request", "params": { "requestId": id },
            }));
        }
    }

    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Sender<Settled>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
