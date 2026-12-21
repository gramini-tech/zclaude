//! The MCP server's protocol loop (JSON-RPC 2.0, one message per line over stdio): the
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

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::task::{Backend, Call, ToolResult, run};
use crate::providers::harness::acp::CancelToken;

/// The protocol revisions spoken, newest first. A client asking for one of these gets it; any
/// other request is answered with the newest.
pub const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The tool's name; with the server's name it is `mcp__zclaude__antigravity_task` in Claude Code.
pub const TOOL: &str = "antigravity_task";
/// The name the server is registered under.
pub const SERVER_NAME: &str = "zclaude";

const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How long a closing server waits for cancelled tasks to wind down.
const CLOSE_GRACE: Duration = Duration::from_secs(8);

#[must_use]
pub fn tool_definition() -> Value {
    json!({
        "name": TOOL,
        "title": "Antigravity task",
        "description": "Hand one whole, self-contained research or planning task to Google \
            Antigravity (the `agy` agent, on the owner's own login). It reads files and searches \
            the web in its own loop under a read-only policy (it never writes or runs commands) \
            and returns its final answer, which can take many minutes. Phrase the prompt so it \
            stands alone: Antigravity sees none of this conversation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "The complete, self-contained question or task."
                },
                "mode": {
                    "type": "string",
                    "enum": ["research", "plan"],
                    "default": "research",
                    "description": "research: investigate and answer. plan: answer with a step-by-step plan."
                },
                "cwd": {
                    "type": "string",
                    "description": "Directory the task works in (default: the server's working directory)."
                }
            },
            "required": ["prompt"]
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": true }
    })
}

fn reply(id: &Value, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn failure(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "title": "zclaude", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "One tool, antigravity_task: delegate a whole research or planning task to \
            Antigravity. It takes minutes; progress is reported while it runs."
    })
}

type InFlight = Rc<RefCell<HashMap<String, CancelToken>>>;

/// Serve until the input ends. Must run inside a `tokio::task::LocalSet`.
pub async fn serve(
    mut input: UnboundedReceiver<Option<String>>,
    output: UnboundedSender<String>,
    backend: Rc<Backend>,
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
                let _ = output.send(reply(&id, &initialize(&params)));
            }
            "ping" => {
                let _ = output.send(reply(&id, &json!({})));
            }
            "tools/list" => {
                let _ = output.send(reply(&id, &json!({ "tools": [tool_definition()] })));
            }
            "tools/call" => call_tool(&id, &params, &backend, &in_flight, &output),
            other => {
                let _ = output.send(failure(
                    &id,
                    METHOD_NOT_FOUND,
                    &format!("no method {other}"),
                ));
            }
        }
    }
    // The client closed the pipe: stop what runs (the agent's process goes with its task).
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

fn call_tool(
    id: &Value,
    params: &Value,
    backend: &Rc<Backend>,
    in_flight: &InFlight,
    output: &UnboundedSender<String>,
) {
    if params.get("name").and_then(Value::as_str) != Some(TOOL) {
        let _ = output.send(failure(id, INVALID_PARAMS, "unknown tool"));
        return;
    }
    let call = match Call::from_args(params.get("arguments").unwrap_or(&Value::Null)) {
        Ok(call) => call,
        Err(why) => {
            let _ = output.send(failure(id, INVALID_PARAMS, &why));
            return;
        }
    };
    let token = params
        .get("_meta")
        .and_then(|m| m.get("progressToken"))
        .cloned();
    let cancel = CancelToken::new();
    let key = id.to_string();
    in_flight.borrow_mut().insert(key.clone(), cancel.clone());
    let (id, backend, in_flight, output) = (
        id.clone(),
        Rc::clone(backend),
        Rc::clone(in_flight),
        output.clone(),
    );
    tokio::task::spawn_local(async move {
        let mut count = 0u64;
        let mut progress = |message: String| {
            let Some(token) = &token else { return };
            count += 1;
            let _ = output.send(
                json!({
                    "jsonrpc": "2.0", "method": "notifications/progress",
                    "params": { "progressToken": token, "progress": count, "message": message },
                })
                .to_string(),
            );
        };
        let result = run(&backend, &call, &cancel, &mut progress).await;
        in_flight.borrow_mut().remove(&key);
        // A cancelled request gets no answer (the specification's rule).
        if let Some(result) = result {
            let _ = output.send(reply(&id, &ToolResult::to_value(&result)));
        }
    });
}
