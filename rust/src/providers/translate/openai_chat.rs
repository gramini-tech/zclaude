//! `OpenAI` Chat Completions against Anthropic Messages: for local `OpenAI`-only servers
//! (vLLM, llama.cpp, LM Studio, Ollama's `OpenAI` route) and the reference xAI driver.
//!
//! Request: system -> a `system` message without Claude Code's billing block, text and
//! images -> `content` (a string, or parts once an image is present), `tool_use` ->
//! `tool_calls` with their ids, each `tool_result` -> its own `tool` message naming that
//! id, tools -> `function` tools with their schema as it is (`OpenAI` takes JSON Schema),
//! `tool_choice` -> `auto`, `none`, `required` or a named function. Consecutive messages
//! of one role merge; an assistant message's thinking blocks have no slot here and are
//! left out.
//!
//! Reply: `message.content` -> text, `tool_calls` -> `tool_use` with the provider's ids;
//! `reasoning_content` is dropped (the client gets text and `tool_use` only, never a
//! thinking block);
//! `stop` -> `end_turn` (or `tool_use` beside a call), `length` -> `max_tokens`,
//! `tool_calls` -> `tool_use`, anything else -> [`Unsupported`]. A streamed call's
//! arguments are accumulated whole and validated as a JSON object before the block is
//! reported; `[DONE]` or an EOF after a finish reason ends the message with the last
//! usage, and an EOF without one is an error.

use std::collections::HashMap;
use std::fmt::Write as _;

use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::{Blocks, Sse, Usage, arr, invalid_object, n, s, system_text, tool_names};
use crate::providers::{StreamTranslator, Translator, Unsupported};

/// The Chat Completions translator. It keeps no state: ids are the provider's own.
#[derive(Debug, Default, Clone, Copy)]
pub struct OpenAiChat;

impl Translator for OpenAiChat {
    fn request(&self, body: &Value, _model: &str, _session: &str) -> Result<Value, Unsupported> {
        request(body)
    }

    fn response(&self, body: &Value, _session: &str) -> Result<Value, Unsupported> {
        response(body)
    }

    fn stream(&self, _session: &str) -> Box<dyn StreamTranslator> {
        Box::new(ChatStream {
            sse: Sse::new(),
            blocks: None,
            usage: Usage::default(),
            model: None,
            id: None,
            call: None,
            calls: 0,
            finish: None,
            ended: false,
            failure: None,
        })
    }

    fn error(&self, status: u16, body: &[u8]) -> Value {
        let (kind, message) = error_message(status, body);
        json!({"type": "error", "error": {"type": kind, "message": message}})
    }
}

// ---------------------------------------------------------------------------------------
// Request.

fn request(body: &Value) -> Result<Value, Unsupported> {
    let messages = arr(body, "messages").ok_or_else(|| Unsupported("no messages".to_owned()))?;
    let names = tool_names(messages);
    let mut out: Vec<Value> = Vec::new();
    if let Some(system) = system_text(body)?.filter(|t| !t.trim().is_empty()) {
        out.push(json!({"role": "system", "content": system}));
    }
    for message in messages {
        let blocks = match message.get("content") {
            Some(Value::Array(blocks)) => blocks.clone(),
            Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
            None => Vec::new(),
            _ => {
                return Err(Unsupported(
                    "message content is neither text nor blocks".to_owned(),
                ));
            }
        };
        match s(message, "role") {
            Some("user") => user_turn(&mut out, &blocks, &names)?,
            Some("assistant") => assistant_turn(&mut out, &blocks)?,
            other => {
                return Err(Unsupported(format!(
                    "message role {other:?} has no chat role"
                )));
            }
        }
    }
    if out.is_empty() {
        return Err(Unsupported("a request with no messages".to_owned()));
    }

    let mut req = Map::new();
    req.insert("messages".to_owned(), Value::Array(out));
    if let Some(tools) = tools(body.get("tools"))? {
        req.insert("tools".to_owned(), Value::Array(tools));
    }
    if let Some(choice) = tool_choice(body.get("tool_choice"))? {
        req.insert("tool_choice".to_owned(), choice);
    }
    for (from, to) in [
        ("max_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("stop_sequences", "stop"),
    ] {
        if let Some(v) = body.get(from).filter(|v| !v.is_null()) {
            req.insert(to.to_owned(), v.clone());
        }
    }
    Ok(Value::Object(req))
}

/// A user message: each `tool_result` is a `tool` message of its own (a server matches
/// it to the call by id); text and images are one user message, joined to the user
/// message before them when there is one.
fn user_turn(
    out: &mut Vec<Value>,
    blocks: &[Value],
    names: &HashMap<&str, &str>,
) -> Result<(), Unsupported> {
    let mut content: Vec<Value> = Vec::new();
    for block in blocks {
        match s(block, "type") {
            Some("text") => {
                if let Some(text) = s(block, "text").filter(|t| !t.is_empty()) {
                    if content.is_empty() && join_user_text(out, text) {
                        continue;
                    }
                    content.push(json!({"type": "text", "text": text}));
                }
            }
            Some("image") => content.extend(image_part(block)),
            Some("tool_result") => {
                flush_user(out, &mut content);
                out.push(result_message(block, names)?);
            }
            Some(kind) => {
                return Err(Unsupported(format!(
                    "a {kind} block in a user message has no chat form"
                )));
            }
            None => return Err(Unsupported("a block with no type".to_owned())),
        }
    }
    flush_user(out, &mut content);
    Ok(())
}

/// Appends text to the last message when it is a plain user message; whether it did.
fn join_user_text(out: &mut [Value], text: &str) -> bool {
    let Some(last) = out.last_mut() else {
        return false;
    };
    if s(last, "role") != Some("user") {
        return false;
    }
    match last.get_mut("content") {
        Some(Value::String(own)) => {
            own.push_str("\n\n");
            own.push_str(text);
            true
        }
        Some(Value::Array(parts)) => {
            parts.push(json!({"type": "text", "text": text}));
            true
        }
        _ => false,
    }
}

/// A new user message from the pending content: a string once it is one text part.
fn flush_user(out: &mut Vec<Value>, content: &mut Vec<Value>) {
    let parts = std::mem::take(content);
    match parts.as_slice() {
        [] => {}
        [one] if s(one, "type") == Some("text") => {
            out.push(
                json!({"role": "user", "content": one.get("text").cloned().unwrap_or(Value::Null)}),
            );
        }
        _ => out.push(json!({"role": "user", "content": parts})),
    }
}

fn image_part(block: &Value) -> Option<Value> {
    let (media_type, data) = super::blob(block)?;
    let url = if data.starts_with("http://") || data.starts_with("https://") {
        data
    } else {
        format!("data:{media_type};base64,{data}")
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}

fn result_message(block: &Value, names: &HashMap<&str, &str>) -> Result<Value, Unsupported> {
    let id = s(block, "tool_use_id").unwrap_or_default();
    if !names.contains_key(id) {
        return Err(Unsupported(format!(
            "tool_result for {id} whose tool_use is not in the messages"
        )));
    }
    let source = block.get("content").unwrap_or(&Value::Null);
    let mut parts = vec![json!({"type": "text", "text": super::text_content(source)})];
    if let Some(blocks) = source.as_array() {
        for image in blocks.iter().filter(|b| s(b, "type") == Some("image")) {
            parts.extend(image_part(image));
        }
    }
    let content = if parts.len() == 1 {
        parts
            .swap_remove(0)
            .get("text")
            .cloned()
            .unwrap_or(Value::Null)
    } else {
        Value::Array(parts)
    };
    Ok(json!({"role": "tool", "tool_call_id": id, "content": content}))
}

/// An assistant message: text is its `content`, each `tool_use` a `tool_call`; a run of
/// assistant messages joins the one before it (content first, then the calls).
fn assistant_turn(out: &mut Vec<Value>, blocks: &[Value]) -> Result<(), Unsupported> {
    let mut text = String::new();
    let mut calls = Vec::new();
    for block in blocks {
        match s(block, "type") {
            Some("text") => {
                if let Some(part) = s(block, "text").filter(|t| !t.is_empty()) {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(part);
                }
            }
            Some("tool_use") => calls.push(tool_call(block)?),
            // Thinking is the model's own and unsigned here; the next turn does not need it.
            Some("thinking" | "redacted_thinking") => {}
            Some(kind) => {
                return Err(Unsupported(format!(
                    "a {kind} block in an assistant message has no chat form"
                )));
            }
            None => return Err(Unsupported("a block with no type".to_owned())),
        }
    }
    if out.last().and_then(|m| s(m, "role")) == Some("assistant") {
        let last = out.last_mut().and_then(Value::as_object_mut);
        if let Some(last) = last {
            if !text.is_empty() {
                match last.get_mut("content") {
                    Some(Value::String(own)) => {
                        own.push_str("\n\n");
                        own.push_str(&text);
                    }
                    _ => {
                        last.insert("content".to_owned(), Value::String(text));
                    }
                }
            }
            if !calls.is_empty() {
                match last.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    Some(existing) => existing.extend(calls),
                    None => {
                        last.insert("tool_calls".to_owned(), Value::Array(calls));
                    }
                }
            }
            return Ok(());
        }
    }
    if text.is_empty() && calls.is_empty() {
        return Ok(());
    }
    let mut message = Map::new();
    message.insert("role".to_owned(), json!("assistant"));
    message.insert("content".to_owned(), json!(text));
    if !calls.is_empty() {
        message.insert("tool_calls".to_owned(), Value::Array(calls));
    }
    out.push(Value::Object(message));
    Ok(())
}

fn tool_call(block: &Value) -> Result<Value, Unsupported> {
    let name = s(block, "name").ok_or_else(|| Unsupported("a tool_use with no name".to_owned()))?;
    let input = match block.get("input") {
        None | Some(Value::Null) => json!({}),
        Some(input @ Value::Object(_)) => input.clone(),
        Some(_) => {
            return Err(Unsupported(format!(
                "tool_use {name} input is not an object"
            )));
        }
    };
    Ok(json!({
        "id": s(block, "id").unwrap_or_default(),
        "type": "function",
        "function": {"name": name, "arguments": input.to_string()},
    }))
}

fn tools(defs: Option<&Value>) -> Result<Option<Vec<Value>>, Unsupported> {
    let Some(defs) = defs else {
        return Ok(None);
    };
    let defs = defs
        .as_array()
        .ok_or_else(|| Unsupported("tools is not an array".to_owned()))?;
    let mut out = Vec::new();
    for def in defs {
        let name = s(def, "name").ok_or_else(|| Unsupported("a tool with no name".to_owned()))?;
        let kind = s(def, "type").unwrap_or("custom");
        let Some(schema) = def.get("input_schema").filter(|v| v.is_object()) else {
            return Err(Unsupported(format!(
                "tool {name} of type {kind} has no input schema; chat completions take only functions"
            )));
        };
        out.push(json!({
            "type": "function",
            "function": {
                "name": name,
                "description": s(def, "description").unwrap_or_default(),
                "parameters": schema,
            },
        }));
    }
    Ok(Some(out))
}

fn tool_choice(choice: Option<&Value>) -> Result<Option<Value>, Unsupported> {
    let Some(choice) = choice else {
        return Ok(None);
    };
    let out = match s(choice, "type") {
        Some("auto") => json!("auto"),
        Some("none") => json!("none"),
        Some("any") => json!("required"),
        Some("tool") => {
            json!({"type": "function", "function": {"name": s(choice, "name").unwrap_or_default()}})
        }
        other => {
            return Err(Unsupported(format!(
                "tool_choice {other:?} has no chat form"
            )));
        }
    };
    Ok(Some(out))
}

// ---------------------------------------------------------------------------------------
// Reply.

/// The tool calls of a message or delta, as `(id, name, arguments text)`.
fn tool_calls_of(message: &Value) -> Result<Vec<(String, String, String)>, Unsupported> {
    let mut out = Vec::new();
    for call in arr(message, "tool_calls").unwrap_or(&[]) {
        let function = call.get("function").unwrap_or(&Value::Null);
        let name = s(function, "name")
            .or_else(|| s(call, "name"))
            .unwrap_or_default();
        if name.is_empty() {
            return Err(Unsupported("a tool_call with no function name".to_owned()));
        }
        out.push((
            s(call, "id").unwrap_or_default().to_owned(),
            name.to_owned(),
            s(function, "arguments").unwrap_or_default().to_owned(),
        ));
    }
    Ok(out)
}

/// Tool arguments as an object: the text must parse whole.
fn arguments(name: &str, text: &str) -> Result<Value, Unsupported> {
    let text = if text.trim().is_empty() { "{}" } else { text };
    if let Some(why) = invalid_object(text) {
        return Err(Unsupported(format!("{name}: {why}")));
    }
    Ok(serde_json::from_str(text).unwrap_or_else(|_| json!({})))
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| s(p, "text"))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn usage_of(usage: &Value) -> Usage {
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|d| n(d, "cached_tokens"))
        .unwrap_or(0);
    Usage {
        input_tokens: n(usage, "prompt_tokens")
            .unwrap_or(0)
            .saturating_sub(cached),
        cache_read_input_tokens: cached,
        cache_creation_input_tokens: 0,
        output_tokens: n(usage, "completion_tokens").unwrap_or(0),
    }
}

/// The stop reason for a finish reason; a failure finish reason is an error.
fn stop_reason(finish: &str, has_call: bool) -> Result<&'static str, Unsupported> {
    Ok(match finish {
        "stop" if has_call => "tool_use",
        "stop" => "end_turn",
        "length" => "max_tokens",
        "tool_calls" | "function_call" => "tool_use",
        other => {
            return Err(Unsupported(format!(
                "the model stopped with finish_reason {other}"
            )));
        }
    })
}

fn response(body: &Value) -> Result<Value, Unsupported> {
    let choice = arr(body, "choices")
        .and_then(<[Value]>::first)
        .ok_or_else(|| Unsupported("a chat reply with no choices".to_owned()))?;
    let message = choice.get("message").unwrap_or(&Value::Null);
    let finish = s(choice, "finish_reason")
        .ok_or_else(|| Unsupported("a chat reply with no finish_reason".to_owned()))?;
    let mut content = Vec::new();
    // `reasoning_content` is the server's own: the client gets text and tool_use only.
    let text = text_of(message.get("content").unwrap_or(&Value::Null));
    if !text.is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
    let mut calls = Vec::new();
    for (id, name, args) in tool_calls_of(message)? {
        calls.push(
            json!({"type": "tool_use", "id": id, "name": name, "input": arguments(&name, &args)?}),
        );
    }
    let has_call = !calls.is_empty();
    content.extend(calls);
    Ok(json!({
        "id": format!("msg_{}", s(body, "id").unwrap_or("chat")),
        "type": "message",
        "role": "assistant",
        "model": s(body, "model").unwrap_or("chat"),
        "content": content,
        "stop_reason": stop_reason(finish, has_call)?,
        "stop_sequence": Value::Null,
        "usage": body.get("usage").map_or_else(Usage::default, usage_of).json(),
    }))
}

// ---------------------------------------------------------------------------------------
// Stream.

/// A tool call's pieces as they arrive.
#[derive(Debug, Default)]
struct Call {
    index: u64,
    id: String,
    name: String,
    arguments: String,
}

struct ChatStream {
    sse: Sse,
    blocks: Option<Blocks>,
    usage: Usage,
    model: Option<String>,
    id: Option<String>,
    /// The call whose arguments are still arriving.
    call: Option<Call>,
    calls: usize,
    finish: Option<String>,
    ended: bool,
    failure: Option<Unsupported>,
}

impl ChatStream {
    fn data(&mut self, data: &str) -> Vec<Bytes> {
        if self.ended {
            return Vec::new();
        }
        if data.trim() == "[DONE]" {
            return self.close();
        }
        let Ok(body) = serde_json::from_str::<Value>(data) else {
            self.fail("the server sent a chunk that is not JSON");
            return Vec::new();
        };
        if let Some(error) = body.get("error").filter(|e| !e.is_null()) {
            let message = s(error, "message").unwrap_or(&error.to_string()).to_owned();
            self.fail(&message);
            return Vec::new();
        }
        if let Some(usage) = body.get("usage").filter(|u| u.is_object()) {
            self.usage = usage_of(usage);
        }
        self.model = s(&body, "model")
            .map(ToOwned::to_owned)
            .or_else(|| self.model.take());
        self.id = s(&body, "id")
            .map(ToOwned::to_owned)
            .or_else(|| self.id.take());
        let Some(choice) = arr(&body, "choices").and_then(<[Value]>::first) else {
            return Vec::new(); // usage-only
        };
        if let Some(finish) = s(choice, "finish_reason").filter(|f| !f.is_empty()) {
            self.finish = Some(finish.to_owned());
        }
        let delta = choice.get("delta").unwrap_or(&Value::Null);
        let mut out = Vec::new();
        // A `reasoning_content` delta is dropped: the client gets text and tool_use only.
        if let Some(text) = delta
            .get("content")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            out.extend(self.blocks().text(text));
        }
        for call in arr(delta, "tool_calls").unwrap_or(&[]) {
            let index = n(call, "index").unwrap_or(0);
            if self.call.as_ref().is_some_and(|open| open.index != index) {
                let open = self.call.take();
                if let Some(open) = open {
                    out.extend(self.complete(&open));
                    if self.ended {
                        return out;
                    }
                }
            }
            let open = self.call.get_or_insert_with(|| Call {
                index,
                ..Call::default()
            });
            if let Some(id) = s(call, "id").filter(|id| !id.is_empty()) {
                id.clone_into(&mut open.id);
            }
            let function = call.get("function").unwrap_or(&Value::Null);
            if let Some(name) = s(function, "name").filter(|n| !n.is_empty()) {
                name.clone_into(&mut open.name);
            }
            open.arguments
                .push_str(s(function, "arguments").unwrap_or_default());
        }
        out
    }

    /// A call whose arguments are complete: validated, then reported as one block.
    fn complete(&mut self, call: &Call) -> Vec<Bytes> {
        if call.name.is_empty() {
            self.fail("a tool_call arrived without a function name");
            return Vec::new();
        }
        match arguments(&call.name, &call.arguments) {
            Ok(input) => {
                self.calls += 1;
                self.blocks().tool_use(&call.id, &call.name, &input)
            }
            Err(e) => {
                self.fail(&e.0);
                Vec::new()
            }
        }
    }

    fn blocks(&mut self) -> &mut Blocks {
        self.blocks.get_or_insert_with(|| {
            Blocks::new(
                self.model.as_deref().unwrap_or("chat"),
                format!("msg_{}", self.id.as_deref().unwrap_or("chat")),
            )
        })
    }

    /// Ends the message when its finish reason arrived; an EOF before it is an error.
    fn close(&mut self) -> Vec<Bytes> {
        if self.ended {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(call) = self.call.take() {
            out.extend(self.complete(&call));
            if self.ended {
                return out;
            }
        }
        let Some(finish) = self.finish.clone() else {
            self.fail("the stream ended without a finish_reason");
            return Vec::new();
        };
        match stop_reason(&finish, self.calls > 0) {
            Ok(stop) => {
                let usage = self.usage;
                out.extend(self.blocks().end(stop, usage));
                self.ended = true;
            }
            Err(e) => {
                self.fail(&e.0);
                out.clear();
            }
        }
        out
    }

    /// The stream failed: nothing more is read, and `finish` reports it (the driver
    /// writes the error event, [`super::stream_error`]).
    fn fail(&mut self, message: &str) {
        self.ended = true;
        self.failure = Some(Unsupported(message.to_owned()));
    }
}

impl StreamTranslator for ChatStream {
    fn feed(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        let mut out = Vec::new();
        for data in self.sse.push(chunk) {
            out.extend(self.data(&data));
        }
        out
    }

    fn finish(&mut self) -> Result<Vec<Bytes>, Unsupported> {
        let mut out = Vec::new();
        for data in self.sse.flush() {
            out.extend(self.data(&data));
        }
        if !self.ended && self.failure.is_none() {
            out.extend(self.close());
        }
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// Errors.

/// Anthropic's error type for an HTTP status and an `OpenAI` error body (`error.message`,
/// `error.type`, `error.code`), the server's own type and code kept in the message beside
/// its text. `context_length_exceeded` stays a client error so Claude Code can compact.
#[must_use]
pub fn error_message(status: u16, body: &[u8]) -> (&'static str, String) {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let error = parsed
        .as_ref()
        .and_then(|p| {
            p.get("error")
                .filter(|e| !e.is_null())
                .or_else(|| p.get("message").filter(|m| m.is_string()))
        })
        .unwrap_or(&Value::Null);
    let text = match error {
        Value::String(text) => text.clone(),
        _ => s(error, "message").unwrap_or_default().to_owned(),
    };
    let text = if text.trim().is_empty() {
        String::from_utf8_lossy(body).trim().to_owned()
    } else {
        text
    };
    let code = match error.get("code") {
        Some(Value::String(code)) => Some(code.clone()),
        Some(Value::Number(code)) => Some(code.to_string()),
        _ => None,
    }
    .filter(|code| !code.is_empty());
    let own_type = s(error, "type").filter(|t| !t.is_empty());
    let kind = match code.as_deref().or(own_type) {
        Some("context_length_exceeded") => "invalid_request_error",
        Some("insufficient_quota") => "rate_limit_error",
        Some("invalid_api_key") => "authentication_error",
        Some(_) | None => match status {
            400 | 422 => "invalid_request_error",
            401 => "authentication_error",
            403 => "permission_error",
            404 => "not_found_error",
            413 => "request_too_large",
            429 => "rate_limit_error",
            503 | 529 => "overloaded_error",
            _ => "api_error",
        },
    };
    let mut message = format!("openai {status}");
    if let Some(own_type) = own_type {
        let _ = write!(message, " [{own_type}]");
    }
    if let Some(code) = code {
        let _ = write!(message, " [{code}]");
    }
    (kind, format!("{message}: {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::translate::testkit;

    const SESSION: &str = "unused";

    fn request_fixture() -> Value {
        testkit::parse(include_str!("fixtures/anthropic_request.json"))
    }

    fn streamed(wire: &str) -> (Vec<Bytes>, Result<Vec<Bytes>, Unsupported>) {
        let mut stream = OpenAiChat.stream(SESSION);
        let mut frames = stream.feed(wire.as_bytes());
        match stream.finish() {
            Ok(tail) => frames.extend(tail),
            Err(e) => return (frames, Err(e)),
        }
        (frames, Ok(Vec::new()))
    }

    #[test]
    fn a_research_exchange_becomes_chat_messages() {
        let out = OpenAiChat
            .request(&request_fixture(), "m", SESSION)
            .unwrap();
        assert_eq!(
            out.get("model"),
            None,
            "the model is the driver's, in its URL"
        );
        let messages = out.get("messages").unwrap().as_array().unwrap();
        let roles: Vec<&str> = messages.iter().map(|m| s(m, "role").unwrap()).collect();
        assert_eq!(
            roles,
            [
                "system",
                "user",
                "assistant",
                "tool",
                "tool",
                "user",
                "assistant",
                "tool",
                "assistant",
                "user"
            ]
        );
        let system = messages[0].get("content").unwrap().as_str().unwrap();
        assert!(
            system.starts_with("You are a research subagent") && !system.contains("billing"),
            "{system}"
        );
        // The assistant's thinking is left out; its two calls carry their ids.
        let calls = messages[2].get("tool_calls").unwrap().as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0],
            json!({"id": "toolu_01", "type": "function", "function": {"name": "Grep", "arguments": "{\"pattern\":\"pick_account|choose\",\"output_mode\":\"content\"}"}})
        );
        assert_eq!(messages[2].get("content").unwrap(), &json!(""));
        // One tool message per result, matched by id; the text after them is a user message.
        assert_eq!(
            messages[3],
            json!({"role": "tool", "tool_call_id": "toolu_01", "content": "src/router.rs:41: fn pick_account("})
        );
        assert_eq!(
            messages[4],
            json!({"role": "tool", "tool_call_id": "toolu_02", "content": "glob timed out after 10s"})
        );
        assert_eq!(
            messages[5],
            json!({"role": "user", "content": "Read src/router.rs around line 41 too."})
        );
        // A result with an image: content parts.
        let with_image = &messages[7];
        assert_eq!(s(with_image, "tool_call_id"), Some("toolu_03"));
        let parts = with_image.get("content").unwrap().as_array().unwrap();
        assert_eq!(
            parts[0],
            json!({"type": "text", "text": "    41  pub fn pick_account(req: &Call) -> Account {"})
        );
        assert_eq!(
            parts[1],
            json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}})
        );
        // Tools pass their schema as it is; what chat has no field for is not sent.
        let tools = out.get("tools").unwrap().as_array().unwrap();
        assert_eq!(tools.len(), 5);
        assert_eq!(
            tools[0],
            json!({"type": "function", "function": {"name": "Read", "description": "Reads a file from the local filesystem.", "parameters": request_fixture().get("tools").unwrap().as_array().unwrap()[0].get("input_schema").unwrap()}})
        );
        assert_eq!(out.get("tool_choice").unwrap(), "auto");
        assert_eq!(out.get("max_tokens").unwrap(), &json!(8000));
        assert_eq!(out.get("temperature").unwrap(), &json!(1));
        assert_eq!(out.get("top_p").unwrap(), &json!(0.95));
        for gone in ["top_k", "thinking", "metadata", "stream", "cache_control"] {
            assert!(out.get(gone).is_none(), "{gone} was sent");
        }
    }

    #[test]
    fn consecutive_user_messages_join_and_tool_choices_map() {
        let body = json!({"max_tokens": 5, "stop_sequences": ["END"], "tool_choice": {"type": "tool", "name": "Read"}, "messages": [
            {"role": "user", "content": "a"},
            {"role": "user", "content": [{"type": "text", "text": "b"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "c"}]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "Read", "input": {"x": 1}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": ""}]}
        ]});
        let out = OpenAiChat.request(&body, "m", SESSION).unwrap();
        let messages = out.get("messages").unwrap().as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0], json!({"role": "user", "content": "a\n\nb"}));
        assert_eq!(
            messages[1],
            json!({"role": "assistant", "content": "c", "tool_calls": [{"id": "t", "type": "function", "function": {"name": "Read", "arguments": "{\"x\":1}"}}]})
        );
        assert_eq!(
            messages[2],
            json!({"role": "tool", "tool_call_id": "t", "content": ""})
        );
        assert_eq!(out.get("stop").unwrap(), &json!(["END"]));
        assert_eq!(
            out.get("tool_choice").unwrap(),
            &json!({"type": "function", "function": {"name": "Read"}})
        );
        let any = OpenAiChat.request(&json!({"max_tokens": 1, "tool_choice": {"type": "any"}, "messages": [{"role": "user", "content": "x"}]}), "m", SESSION).unwrap();
        assert_eq!(any.get("tool_choice").unwrap(), "required");
    }

    #[test]
    fn what_chat_cannot_express_is_refused() {
        let cases: Vec<(&str, Value)> = vec![
            ("no messages", json!({})),
            (
                "a result without its call",
                json!({"max_tokens": 1, "messages": [{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "ghost", "content": "x"}]}]}),
            ),
            (
                "a server tool",
                json!({"max_tokens": 1, "tools": [{"type": "web_search_20250305", "name": "web_search"}], "messages": [{"role": "user", "content": "x"}]}),
            ),
            (
                "a document",
                json!({"max_tokens": 1, "messages": [{"role": "user", "content": [{"type": "document", "source": {}}]}]}),
            ),
            (
                "a system image",
                json!({"max_tokens": 1, "system": [{"type": "image"}], "messages": [{"role": "user", "content": "x"}]}),
            ),
        ];
        for (why, body) in cases {
            assert!(
                OpenAiChat.request(&body, "m", SESSION).is_err(),
                "{why} went through"
            );
        }
    }

    #[test]
    fn a_plain_reply_is_an_anthropic_message() {
        let reply = OpenAiChat
            .response(
                &testkit::parse(include_str!("fixtures/openai_plain.json")),
                SESSION,
            )
            .unwrap();
        assert_eq!(reply.get("id").unwrap(), "msg_chatcmpl-plain");
        assert_eq!(reply.get("model").unwrap(), "qwen3-32b");
        assert_eq!(reply.get("stop_reason").unwrap(), "end_turn");
        assert_eq!(
            reply.get("content").unwrap(),
            &json!([{"type": "text", "text": "The router picks an account in src/router.rs:41."}])
        );
        assert_eq!(
            reply.get("usage").unwrap(),
            &json!({"input_tokens": 200, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 1000, "output_tokens": 12})
        );
    }

    #[test]
    fn reasoning_content_is_dropped() {
        let reply = OpenAiChat
            .response(
                &testkit::parse(include_str!("fixtures/openai_reasoning.json")),
                SESSION,
            )
            .unwrap();
        assert_eq!(
            reply.get("content").unwrap(),
            &json!([{"type": "text", "text": "Done."}])
        );
    }

    #[test]
    fn tool_calls_become_tool_use_with_the_providers_ids() {
        let reply = OpenAiChat
            .response(
                &testkit::parse(include_str!("fixtures/openai_calls.json")),
                SESSION,
            )
            .unwrap();
        assert_eq!(reply.get("stop_reason").unwrap(), "tool_use");
        assert_eq!(
            reply.get("content").unwrap(),
            &json!([
                {"type": "tool_use", "id": "call_A", "name": "Read", "input": {"file_path": "src/router.rs", "limit": 40}},
                {"type": "tool_use", "id": "call_B", "name": "Grep", "input": {}}
            ])
        );
    }

    #[test]
    fn every_failure_reply_is_an_error_and_length_is_max_tokens() {
        let fixture = testkit::parse(include_str!("fixtures/openai_failures.json"));
        for (why, body) in fixture.as_object().unwrap() {
            if why == "length" {
                assert_eq!(
                    OpenAiChat
                        .response(body, SESSION)
                        .unwrap()
                        .get("stop_reason")
                        .unwrap(),
                    "max_tokens"
                );
                continue;
            }
            let err = match OpenAiChat.response(body, SESSION) {
                Err(err) => err,
                Ok(reply) => panic!("{why} became {}", reply.get("stop_reason").unwrap()),
            };
            let needle = match why.as_str() {
                "truncated arguments" => "not complete JSON",
                "arguments not an object" => "not an object",
                other => other,
            };
            assert!(err.0.contains(needle), "{why}: {}", err.0);
        }
    }

    #[test]
    fn chat_errors_keep_the_code_and_the_text() {
        let cases = testkit::parse(include_str!("fixtures/openai_errors.json"));
        for case in cases.as_array().unwrap() {
            let status = u16::try_from(case.get("status").unwrap().as_u64().unwrap()).unwrap();
            let body = match case.get("body").unwrap() {
                Value::String(text) => text.clone(),
                body => body.to_string(),
            };
            let out = OpenAiChat.error(status, body.as_bytes());
            let err = out.get("error").unwrap();
            let message = err.get("message").unwrap().as_str().unwrap();
            assert_eq!(out.get("type").unwrap(), "error");
            match case.get("why").unwrap().as_str().unwrap() {
                "bad key" => {
                    assert_eq!(err.get("type").unwrap(), "authentication_error");
                    assert!(
                        message.contains("invalid_api_key")
                            && message.contains("Incorrect API key"),
                        "{message}"
                    );
                }
                "context length" => {
                    assert_eq!(
                        err.get("type").unwrap(),
                        "invalid_request_error",
                        "Claude Code compacts on it"
                    );
                    assert!(
                        message.contains("context_length_exceeded")
                            && message.contains("9000 tokens"),
                        "{message}"
                    );
                }
                "quota" | "burst" => assert_eq!(err.get("type").unwrap(), "rate_limit_error"),
                "model" => assert_eq!(err.get("type").unwrap(), "not_found_error"),
                "overloaded" => assert_eq!(err.get("type").unwrap(), "overloaded_error"),
                "a bare string" => assert!(message.contains("upstream boomed"), "{message}"),
                "not json" => assert!(message.contains("bad gateway"), "{message}"),
                other => panic!("no assertion for {other}"),
            }
            assert!(
                message.starts_with(&format!("openai {status}")),
                "{message}"
            );
        }
    }

    #[test]
    fn a_text_stream_ends_on_done_with_the_usage_that_came_after_the_finish() {
        let (frames, end) = streamed(include_str!("fixtures/openai_stream_text.sse"));
        assert_eq!(end.unwrap().len(), 0);
        let events = testkit::events(&frames);
        let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert_eq!(
            events[0].1.get("message").unwrap().get("id").unwrap(),
            "msg_chatcmpl-s1"
        );
        assert_eq!(
            events[0].1.get("message").unwrap().get("model").unwrap(),
            "qwen3-32b"
        );
        let delta = &events[5].1;
        assert_eq!(
            delta.get("delta").unwrap().get("stop_reason").unwrap(),
            "end_turn"
        );
        assert_eq!(
            delta.get("usage").unwrap(),
            &json!({"input_tokens": 200, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 600, "output_tokens": 12})
        );
    }

    #[test]
    fn streamed_calls_accumulate_whole_across_a_usage_only_chunk() {
        let wire = include_str!("fixtures/openai_stream_calls.sse");
        let chunks: Vec<String> = wire
            .split("\n\n")
            .filter(|c| !c.is_empty())
            .map(|c| format!("{c}\n\n"))
            .collect();
        assert_eq!(chunks.len(), 10);
        let mut stream = OpenAiChat.stream(SESSION);
        let mut frames = Vec::new();
        for chunk in &chunks[..4] {
            frames.extend(stream.feed(chunk.as_bytes()));
        }
        // Reasoning deltas are dropped, and the call's arguments are half in: nothing at all
        // is reported yet.
        assert_eq!(frames.len(), 0, "{}", testkit::text_of(&frames));
        let usage_only = stream.feed(chunks[4].as_bytes());
        assert!(usage_only.is_empty(), "{}", testkit::text_of(&usage_only));
        for chunk in &chunks[5..] {
            frames.extend(stream.feed(chunk.as_bytes()));
        }
        frames.extend(stream.finish().unwrap());
        let events = testkit::events(&frames);
        let text = testkit::text_of(&frames);
        assert_eq!(
            text.matches("event: content_block_start").count(),
            2,
            "call A, call B"
        );
        assert_eq!(text.matches("event: content_block_stop").count(), 2);
        let tools: Vec<&Value> = events
            .iter()
            .filter(|(_, d)| {
                d.get("content_block")
                    .is_some_and(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            })
            .map(|(_, d)| d)
            .collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(
            tools[0].get("content_block").unwrap(),
            &json!({"type": "tool_use", "id": "call_A", "name": "Read", "input": {}})
        );
        assert_eq!(
            tools[1].get("content_block").unwrap().get("id").unwrap(),
            "call_B"
        );
        let json_deltas: Vec<&str> = events
            .iter()
            .filter(|(_, d)| {
                d.get("delta").is_some_and(|x| {
                    x.get("type").and_then(Value::as_str) == Some("input_json_delta")
                })
            })
            .map(|(_, d)| {
                d.get("delta")
                    .unwrap()
                    .get("partial_json")
                    .unwrap()
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            json_deltas,
            [
                "{\"file_path\":\"src/router.rs\",\"limit\":40}",
                "{\"pattern\":\"^fn \"}"
            ]
        );
        let delta = &events[events.len() - 2].1;
        assert_eq!(
            delta.get("delta").unwrap().get("stop_reason").unwrap(),
            "tool_use"
        );
        assert_eq!(
            delta.get("usage").unwrap().get("output_tokens").unwrap(),
            &json!(45),
            "the usage chunk after the finish reason"
        );
        assert!(text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
    }

    #[test]
    fn a_stream_survives_every_split_of_its_bytes() {
        let wire = include_str!("fixtures/openai_stream_calls.sse");
        let whole = streamed(wire).0;
        let mut stream = OpenAiChat.stream(SESSION);
        let mut piecewise = Vec::new();
        for cut in 0..wire.len() {
            piecewise.extend(stream.feed(wire.as_bytes().get(cut..cut + 1).unwrap_or(&[])));
        }
        piecewise.extend(stream.finish().unwrap());
        assert_eq!(testkit::text_of(&whole), testkit::text_of(&piecewise));
    }

    #[test]
    fn truncated_tool_json_is_an_error_never_a_half_tool_use() {
        let (frames, end) = streamed(include_str!("fixtures/openai_stream_truncated_json.sse"));
        let err = end.unwrap_err();
        assert!(
            err.0.contains("not complete JSON") && err.0.contains("Read"),
            "{}",
            err.0
        );
        let text = testkit::text_of(&frames);
        assert!(
            !text.contains("message_stop") && !text.contains("tool_use"),
            "the call is validated before it is reported, and the driver writes the error: {text}"
        );
    }

    #[test]
    fn a_stream_without_a_finish_reason_is_an_error_even_with_done() {
        let (frames, end) = streamed(include_str!("fixtures/openai_stream_eof.sse"));
        let err = end.unwrap_err();
        assert!(err.0.contains("finish_reason"), "{}", err.0);
        let text = testkit::text_of(&frames);
        assert!(
            text.contains("\"The ans\"")
                && text.contains("\"wer is\"")
                && !text.contains("message_stop"),
            "{text}"
        );
    }

    #[test]
    fn an_error_in_the_stream_ends_it_with_that_message() {
        let wire = "data: {\"error\": {\"message\":\"model is loading\", \"type\": \"server_error\"}}\n\ndata: [DONE]\n\n";
        let (frames, end) = streamed(wire);
        assert_eq!(frames.len(), 0);
        assert!(end.unwrap_err().0.contains("model is loading"));
        let event = testkit::text_of(&[super::super::stream_error(&Unsupported(
            "model is loading".to_owned(),
        ))]);
        assert!(
            event.contains("event: error") && event.contains("model is loading"),
            "{event}"
        );
    }
}
