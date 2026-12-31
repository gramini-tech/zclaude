//! A server's protocol loop (JSON-RPC 2.0, one message per line over stdio): the
//! `initialize` handshake with version negotiation, `ping`, `tools/list`, `tools/call`, and the
//! notifications `notifications/cancelled` (in) and `notifications/progress` (out).
//!
//! A `tools/call` runs as its own local task, so `notifications/cancelled`, `ping` and further
//! calls are served while it works. The loop talks to two channels, so a test drives it in
//! memory and the binary wires them to stdin and stdout.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::ToolResult;
use crate::native::cancel::Cancel;

/// The protocol revisions spoken, newest first. A client asking for one of these gets it; any
/// other request is answered with the newest.
pub const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// A message about how far a call is.
pub type Progress = Box<dyn FnMut(String)>;

/// What a server has to offer.
pub trait Offers: 'static {
    const NAME: &'static str;
    /// How to use it, in a line for the model.
    const ABOUT: &'static str;

    fn tools(&self) -> Vec<Value>;

    /// Begin the call of a tool; an error where it is none, or its input makes no sense. It comes
    /// to nothing when it was cancelled.
    fn call(
        self: Rc<Self>,
        name: &str,
        input: &Value,
        cancel: Cancel,
        progress: Progress,
    ) -> Result<LocalBoxFuture<'static, Option<ToolResult>>, String>;
}

const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How long a closing server waits for cancelled tasks to wind down.
const CLOSE_GRACE: Duration = Duration::from_secs(8);

fn reply(id: &Value, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn failure(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn initialize<S: Offers>(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": S::NAME, "title": "cdeck", "version": env!("CARGO_PKG_VERSION") },
        "instructions": S::ABOUT,
    })
}

type InFlight = Rc<RefCell<HashMap<String, Cancel>>>;

/// Serve until the input ends. Must run inside a `tokio::task::LocalSet`.
pub async fn serve<S: Offers>(
    mut input: UnboundedReceiver<Option<String>>,
    output: UnboundedSender<String>,
    server: Rc<S>,
) {
    let in_flight: InFlight = Rc::default();
    while let Some(Some(line)) = input.recv().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            if !line.trim().is_empty() {
                let _ = output.send(failure(&Value::Null, -32700, "parse error"));
            }
            continue;
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue; // a response to something we never asked
        };
        let Some(id) = id else {
            if method == "notifications/cancelled"
                && let Some(request) = params.get("requestId")
                && let Some(token) = in_flight.borrow().get(&request.to_string())
            {
                token.cancel();
            }
            continue;
        };
        match method {
            "initialize" => {
                let _ = output.send(reply(&id, &initialize::<S>(&params)));
            }
            "ping" => {
                let _ = output.send(reply(&id, &json!({})));
            }
            "tools/list" => {
                let _ = output.send(reply(&id, &json!({ "tools": server.tools() })));
            }
            "tools/call" => call_tool(&id, &params, &server, &in_flight, &output),
            other => {
                let _ = output.send(failure(
                    &id,
                    METHOD_NOT_FOUND,
                    &format!("no method {other}"),
                ));
            }
        }
    }
    wind_down(&in_flight).await;
}

/// The client closed the pipe: stop what runs (an agent's process goes with its task).
async fn wind_down(in_flight: &InFlight) {
    for token in in_flight.borrow().values() {
        token.cancel();
    }
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while !in_flight.borrow().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Says how far a call is to whoever asked to hear it.
fn progress(params: &Value, output: &UnboundedSender<String>) -> Progress {
    let token = params.pointer("/_meta/progressToken").cloned();
    let (mut count, output) = (0u64, output.clone());
    Box::new(move |message| {
        let Some(token) = &token else { return };
        count += 1;
        let note = json!({
            "jsonrpc": "2.0", "method": "notifications/progress",
            "params": { "progressToken": token, "progress": count, "message": message },
        });
        let _ = output.send(note.to_string());
    })
}

fn call_tool<S: Offers>(
    id: &Value,
    params: &Value,
    server: &Rc<S>,
    in_flight: &InFlight,
    output: &UnboundedSender<String>,
) {
    let name = params.get("name").and_then(Value::as_str);
    let input = params.get("arguments").unwrap_or(&Value::Null);
    let (cancel, progress) = (Cancel::default(), progress(params, output));
    let called = Rc::clone(server).call(name.unwrap_or_default(), input, cancel.clone(), progress);
    let work = match called {
        Ok(work) => work,
        Err(why) => {
            let _ = output.send(failure(id, INVALID_PARAMS, &why));
            return;
        }
    };
    let key = id.to_string();
    in_flight.borrow_mut().insert(key.clone(), cancel);
    let (id, in_flight, output) = (id.clone(), Rc::clone(in_flight), output.clone());
    tokio::task::spawn_local(async move {
        let result = work.await;
        in_flight.borrow_mut().remove(&key);
        // A cancelled request gets no answer (the specification's rule).
        if let Some(result) = result {
            let _ = output.send(reply(&id, &result.to_value()));
        }
    });
}
