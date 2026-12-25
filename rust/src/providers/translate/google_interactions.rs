//! Google's Interactions API against Anthropic Messages: what a Google AI plan is reached by from
//! an app of its own (`interactions:createPerUserQuota`).
//!
//! Request: the exchange is stateless (`store: false`), so every turn carries the whole history as
//! steps: `user_input`, `model_output`, `thought`, `function_call`, `function_result`. A tool's
//! schema goes as it is. Every request streams; a client that did not ask for that gets the
//! stream gathered.
//!
//! Signatures: Google signs its thoughts and its calls, and refuses a history whose call has lost
//! its signature. A thought becomes a `thinking` block with the whole step in its signature, as
//! `<TAG>:<json>`; a call's signature travels in a `thinking` block of its own, before the call,
//! since `tool_use` has no place for one. The next request reads both back. Thinking that another
//! provider signed is left out, and a call that nobody signed gets Google's documented stand-in.
//!
//! Reply: text and summaries stream as they come, a call is reported whole when its step stops.
//! `interaction.completed` ends the message; anything else that ends it is [`Unsupported`].
//!
//! Sources, read 25 Dec 2026: `anomalyco/opencode` (MIT) `packages/ai/src/protocols/google-interactions.ts`
//! and its recorded exchanges, of which three are the fixtures here.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::gemini::{DUMMY_SIGNATURE, error_message};
use super::openai_responses::{nearest_effort, wanted_effort};
use super::{
    Blocks, Sse, Usage, arr, blob, invalid_object, n, s, stable_id, system_text, text_content,
    tool_names,
};
use crate::providers::{StreamTranslator, Translator, Unsupported};

/// The prefix of our signatures: only blocks with it are read back.
const TAG: &str = "google-plan";

/// The levels every model of the plan takes, weakest first.
const LEVELS: [&str; 3] = ["low", "medium", "high"];

/// The codes by which Google says that it holds an answer back.
const BLOCKED: [&str; 7] = [
    "CONTENT_BLOCKED",
    "SAFETY",
    "PROHIBITED_CONTENT",
    "BLOCKLIST",
    "RECITATION",
    "SPII",
    "IMAGE_SAFETY",
];

/// The translator. It keeps no state: all that it needs comes back in the history.
#[derive(Debug, Clone, Copy)]
pub struct Interactions;

impl Translator for Interactions {
    fn request(&self, body: &Value, model: &str, _session: &str) -> Result<Value, Unsupported> {
        request(body, model)
    }

    fn response(&self, _body: &Value, _session: &str) -> Result<Value, Unsupported> {
        Err(refused("google answered a streamed request with no stream"))
    }

    fn gathered(&self, stream: &[u8]) -> Option<Result<Value, Unsupported>> {
        Some(whole(stream))
    }

    fn stream(&self, _session: &str) -> Box<dyn StreamTranslator> {
        Box::new(InteractionsStream {
            reader: Reader::default(),
            blocks: None,
        })
    }

    fn error(&self, status: u16, body: &[u8]) -> Value {
        let (kind, message) = error_message(status, body);
        json!({"type": "error", "error": {"type": kind, "message": in_known_words(message)}})
    }
}

fn refused(what: impl Into<String>) -> Unsupported {
    Unsupported(what.into())
}

/// The words clients know when the conversation is too long.
fn in_known_words(message: String) -> String {
    let lower = message.to_lowercase();
    if lower.contains("token count") && lower.contains("exceeds the maximum") {
        format!("prompt is too long: {message}")
    } else {
        message
    }
}

// ---------------------------------------------------------------------------------------
// Request.

fn request(body: &Value, model: &str) -> Result<Value, Unsupported> {
    let given = |name: &str| body.get(name).is_some_and(|v| !v.is_null());
    if let Some(name) = ["top_k", "mcp_servers", "container"]
        .into_iter()
        .find(|name| given(name))
    {
        return Err(refused(format!(
            "the Interactions API has no {name}; send the request without it"
        )));
    }
    if body.pointer("/output_config/format").is_some() {
        return Err(refused(
            "an answer by a schema has no translation to the Interactions API",
        ));
    }
    let input = steps(arr(body, "messages").ok_or_else(|| refused("no messages"))?)?;
    if input.is_empty() {
        return Err(refused("a request with no messages"));
    }
    let mut out = Map::new();
    out.insert("model".to_owned(), json!(model));
    out.insert("input".to_owned(), Value::Array(input));
    out.insert("stream".to_owned(), json!(true));
    out.insert("store".to_owned(), json!(false));
    if let Some(system) = system_text(body)?.filter(|t| !t.trim().is_empty()) {
        out.insert("system_instruction".to_owned(), json!(system));
    }
    let tools = tools(body)?;
    if !tools.is_empty() {
        out.insert("tools".to_owned(), Value::Array(tools));
    }
    out.insert(
        "generation_config".to_owned(),
        Value::Object(generation(body)?),
    );
    Ok(Value::Object(out))
}

fn tools(body: &Value) -> Result<Vec<Value>, Unsupported> {
    arr(body, "tools")
        .unwrap_or_default()
        .iter()
        .map(|def| {
            let name = s(def, "name").ok_or_else(|| refused("a tool with no name"))?;
            let schema = def.get("input_schema").filter(|v| v.is_object());
            let schema = schema.ok_or_else(|| {
                refused(format!(
                    "tool {name} has no input schema; only functions can be offered"
                ))
            })?;
            Ok(json!({
                "type": "function", "name": name,
                "description": s(def, "description").unwrap_or_default(), "parameters": schema,
            }))
        })
        .collect()
}

fn generation(body: &Value) -> Result<Map<String, Value>, Unsupported> {
    let mut out = Map::new();
    if let Some(max) = n(body, "max_tokens") {
        out.insert("max_output_tokens".to_owned(), json!(max));
    }
    for name in ["temperature", "top_p"] {
        if let Some(value) = body.get(name).filter(|v| !v.is_null()) {
            out.insert(name.to_owned(), value.clone());
        }
    }
    if let Some(stops) = arr(body, "stop_sequences").filter(|stops| !stops.is_empty()) {
        out.insert("stop_sequences".to_owned(), json!(stops));
    }
    if let Some(level) = wanted_effort(body).and_then(|wanted| nearest_effort(wanted, &LEVELS)) {
        out.insert("thinking_level".to_owned(), json!(level));
    }
    let thinking = body.get("thinking").unwrap_or(&Value::Null);
    if matches!(s(thinking, "type"), Some("enabled" | "adaptive"))
        && s(thinking, "display") != Some("omitted")
    {
        out.insert("thinking_summaries".to_owned(), json!("auto"));
    }
    if let Some(choice) = body.get("tool_choice").filter(|c| !c.is_null()) {
        let choice = match s(choice, "type") {
            Some(word @ ("auto" | "any" | "none")) => json!(word),
            Some("tool") => {
                json!({"allowed_tools": {"mode": "any", "tools": [s(choice, "name")]}})
            }
            other => {
                return Err(refused(format!("tool_choice {other:?} has no translation")));
            }
        };
        out.insert("tool_choice".to_owned(), choice);
    }
    Ok(out)
}

/// The messages as steps.
fn steps(messages: &[Value]) -> Result<Vec<Value>, Unsupported> {
    let names = tool_names(messages);
    let mut out = Vec::new();
    for message in messages {
        let said;
        let blocks = match message.get("content") {
            Some(Value::Array(blocks)) => blocks.as_slice(),
            Some(Value::String(text)) => {
                said = [json!({"type": "text", "text": text})];
                &said
            }
            None => &[],
            Some(_) => return Err(refused("message content is neither text nor blocks")),
        };
        match s(message, "role") {
            Some("user") => user(blocks, &names, &mut out)?,
            Some("assistant") => assistant(blocks, &mut out)?,
            other => return Err(refused(format!("message role {other:?} has no step"))),
        }
    }
    Ok(out)
}

fn flush(kind: &str, content: &mut Vec<Value>, out: &mut Vec<Value>) {
    if !content.is_empty() {
        out.push(json!({"type": kind, "content": std::mem::take(content)}));
    }
}

/// Text and pictures are one input; each result is a step of its own, in its place.
fn user(
    blocks: &[Value],
    names: &HashMap<&str, &str>,
    out: &mut Vec<Value>,
) -> Result<(), Unsupported> {
    let mut content = Vec::new();
    for block in blocks {
        if s(block, "type") != Some("tool_result") {
            content.extend(part(block)?);
            continue;
        }
        flush("user_input", &mut content, out);
        let id = s(block, "tool_use_id").unwrap_or_default();
        let name = names.get(id).ok_or_else(|| {
            refused(format!(
                "tool_result for {id} whose tool_use is not in the messages"
            ))
        })?;
        let mut step = json!({
            "type": "function_result", "call_id": id, "name": name, "result": result(block)?,
        });
        if block.get("is_error") == Some(&Value::Bool(true))
            && let Some(step) = step.as_object_mut()
        {
            step.insert("is_error".to_owned(), json!(true));
        }
        out.push(step);
    }
    flush("user_input", &mut content, out);
    Ok(())
}

/// A result's text, or its parts once it holds more than text.
fn result(block: &Value) -> Result<Value, Unsupported> {
    let content = block.get("content").unwrap_or(&Value::Null);
    match content.as_array() {
        Some(blocks) if blocks.iter().any(|b| s(b, "type") != Some("text")) => {
            let mut parts = Vec::new();
            for block in blocks {
                parts.extend(part(block)?);
            }
            Ok(Value::Array(parts))
        }
        _ => Ok(json!(text_content(content))),
    }
}

/// A text, picture or document as a content part; `None` for empty text.
fn part(block: &Value) -> Result<Option<Value>, Unsupported> {
    let text = |text: &str| json!({"type": "text", "text": text});
    match s(block, "type") {
        Some("text") => Ok(s(block, "text").filter(|t| !t.is_empty()).map(text)),
        Some(kind @ ("image" | "document")) => {
            let source = block.get("source").unwrap_or(&Value::Null);
            if s(source, "type") == Some("text") {
                return Ok(s(source, "data").map(text));
            }
            let (media_type, data) = blob(block)
                .ok_or_else(|| refused(format!("a {kind} has a source that cannot be sent")))?;
            let field = if s(source, "type") == Some("url") {
                "uri"
            } else {
                "data"
            };
            Ok(Some(
                json!({"type": kind, field: data, "mime_type": media_type}),
            ))
        }
        other => Err(refused(format!("a {other:?} block has no content part"))),
    }
}

fn assistant(blocks: &[Value], out: &mut Vec<Value>) -> Result<(), Unsupported> {
    let mut content = Vec::new();
    // Google wants the first call of a turn signed, or a signed step before it.
    let mut signed = false;
    let mut for_call = None;
    for block in blocks {
        match s(block, "type") {
            Some("text") => content.extend(part(block)?),
            Some("thinking") => match own(block) {
                Some(step) if s(&step, "type") == Some("thought") => {
                    flush("model_output", &mut content, out);
                    signed = true;
                    out.push(step);
                }
                Some(step) => for_call = s(&step, "signature").map(str::to_owned),
                None => {}
            },
            Some("redacted_thinking") => {}
            Some("tool_use") => {
                flush("model_output", &mut content, out);
                let name = s(block, "name").ok_or_else(|| refused("a tool_use with no name"))?;
                let input = block.get("input").filter(|v| !v.is_null()).cloned();
                let mut step = json!({
                    "type": "function_call", "id": s(block, "id"), "name": name,
                    "arguments": input.unwrap_or_else(|| json!({})),
                });
                let signature = for_call
                    .take()
                    .or_else(|| (!signed).then(|| DUMMY_SIGNATURE.to_owned()));
                if let (Some(signature), Some(step)) = (signature, step.as_object_mut()) {
                    step.insert("signature".to_owned(), json!(signature));
                    signed = true;
                }
                out.push(step);
            }
            other => {
                return Err(refused(format!(
                    "a {other:?} block in an assistant message has no step"
                )));
            }
        }
    }
    flush("model_output", &mut content, out);
    Ok(())
}

/// The signature of a block that carries `step`.
fn packed(step: &Value) -> String {
    format!("{TAG}:{step}")
}

/// What a `thinking` block of ours carries; `None` for another's.
fn own(block: &Value) -> Option<Value> {
    let packed = s(block, "signature")?
        .strip_prefix(TAG)?
        .strip_prefix(':')?;
    let step = serde_json::from_str::<Value>(packed).ok();
    if step.is_none() {
        tracing::warn!("a thought signature of ours cannot be read; the block is left out");
    }
    step
}

// ---------------------------------------------------------------------------------------
// Reply.

/// What a stream says, piece by piece.
enum Piece {
    Think(String),
    /// The signature that ends a thought.
    Sign(String),
    Text(String),
    Call {
        id: String,
        name: String,
        input: Value,
    },
    End {
        stop: &'static str,
        usage: Usage,
    },
}

/// A step that has begun and has not stopped.
enum Open {
    Thought {
        signature: String,
        summary: String,
    },
    Output,
    Call {
        id: String,
        name: String,
        signature: String,
        /// What came with its start, for a call whose arguments never came as deltas.
        given: Value,
        arguments: String,
    },
}

/// Reads a stream's events into pieces.
#[derive(Default)]
struct Reader {
    sse: Sse,
    model: Option<String>,
    /// The message's id: Google names none in a stateless exchange, and clients tell messages
    /// apart by it.
    id: String,
    open: BTreeMap<u64, Open>,
    has_call: bool,
    ended: bool,
    failure: Option<Unsupported>,
}

impl Reader {
    fn feed(&mut self, chunk: &[u8]) -> Vec<Piece> {
        let events = self.sse.push(chunk);
        self.read(&events)
    }

    /// The end of the bytes: what was still on its way, or why the reply is none.
    fn finish(&mut self) -> Result<Vec<Piece>, Unsupported> {
        let events = self.sse.flush();
        let pieces = self.read(&events);
        match (&self.failure, self.ended) {
            (Some(failure), _) => Err(failure.clone()),
            (None, true) => Ok(pieces),
            (None, false) => Err(refused(
                "the google stream ended before the reply was finished",
            )),
        }
    }

    fn read(&mut self, events: &[String]) -> Vec<Piece> {
        let mut out = Vec::new();
        for data in events {
            if self.ended || self.failure.is_some() || data.trim() == "[DONE]" {
                continue;
            }
            let read = serde_json::from_str::<Value>(data)
                .map_err(|_| refused("google sent an event that is not JSON"))
                .and_then(|event| self.event(&event, &mut out));
            self.failure = read.err();
        }
        out
    }

    fn event(&mut self, event: &Value, out: &mut Vec<Piece>) -> Result<(), Unsupported> {
        let index = n(event, "index").unwrap_or(0);
        let interaction = event.get("interaction").unwrap_or(&Value::Null);
        match s(event, "event_type").unwrap_or_default() {
            "interaction.created" => {
                self.model = s(interaction, "model").map(str::to_owned);
                self.id = fresh_id();
            }
            "step.start" => self.start(index, event.get("step").unwrap_or(&Value::Null), out)?,
            "step.delta" => self.delta(index, event.get("delta").unwrap_or(&Value::Null), out)?,
            "step.stop" => {
                if let Some(step) = self.open.remove(&index) {
                    self.stop(step, out)?;
                }
            }
            "interaction.completed" => self.completed(interaction, out)?,
            "error" => {
                let error = event.get("error").unwrap_or(event);
                return self.failed(std::slice::from_ref(error), &Value::Null, out);
            }
            _ => {}
        }
        Ok(())
    }

    fn start(&mut self, index: u64, step: &Value, out: &mut Vec<Piece>) -> Result<(), Unsupported> {
        let field = |name: &str| s(step, name).unwrap_or_default().to_owned();
        let open = match s(step, "type") {
            Some("thought") => {
                let summary: Vec<&str> = arr(step, "summary")
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|part| s(part, "text"))
                    .collect();
                let summary = summary.concat();
                if !summary.is_empty() {
                    out.push(Piece::Think(summary.clone()));
                }
                Open::Thought {
                    signature: field("signature"),
                    summary,
                }
            }
            Some("model_output") => {
                for part in arr(step, "content").unwrap_or_default() {
                    let text = s(part, "text").ok_or_else(|| {
                        refused(format!("google answered with a {:?}", s(part, "type")))
                    })?;
                    out.push(Piece::Text(text.to_owned()));
                }
                Open::Output
            }
            Some("function_call") => Open::Call {
                id: field("id"),
                name: field("name"),
                signature: field("signature"),
                given: step.get("arguments").cloned().unwrap_or_default(),
                arguments: String::new(),
            },
            other => {
                return Err(refused(format!(
                    "google sent a step this build does not know: {other:?}"
                )));
            }
        };
        self.open.insert(index, open);
        Ok(())
    }

    fn delta(
        &mut self,
        index: u64,
        delta: &Value,
        out: &mut Vec<Piece>,
    ) -> Result<(), Unsupported> {
        let kind = s(delta, "type").unwrap_or_default();
        let text = |name: &str| s(delta, name).unwrap_or_default();
        match (kind, self.open.get_mut(&index)) {
            ("text", Some(Open::Output)) => out.push(Piece::Text(text("text").to_owned())),
            ("text_annotation_delta", _) => {}
            ("thought_summary", Some(Open::Thought { summary, .. })) => {
                let more = delta.get("content").and_then(|c| s(c, "text"));
                let more = more.unwrap_or_default();
                summary.push_str(more);
                out.push(Piece::Think(more.to_owned()));
            }
            (
                "thought_signature",
                Some(Open::Thought { signature, .. } | Open::Call { signature, .. }),
            ) => text("signature").clone_into(signature),
            ("arguments_delta", Some(Open::Call { arguments, .. })) => {
                arguments.push_str(text("arguments"));
            }
            (kind, _) => {
                return Err(refused(format!(
                    "google sent a {kind} where this build expects none"
                )));
            }
        }
        Ok(())
    }

    fn stop(&mut self, step: Open, out: &mut Vec<Piece>) -> Result<(), Unsupported> {
        match step {
            Open::Output => {}
            Open::Thought { signature, summary } => {
                if signature.is_empty() {
                    return Ok(());
                }
                let mut step = json!({"type": "thought", "signature": signature});
                if let Some(fields) = step.as_object_mut().filter(|_| !summary.is_empty()) {
                    let summary = json!([{"type": "text", "text": summary}]);
                    fields.insert("summary".to_owned(), summary);
                }
                out.push(Piece::Think(String::new()));
                out.push(Piece::Sign(packed(&step)));
            }
            Open::Call {
                id,
                name,
                signature,
                given,
                arguments,
            } => {
                if id.is_empty() || name.is_empty() {
                    return Err(refused("google sent a call with no id or no name"));
                }
                let text = if arguments.is_empty() {
                    given.to_string()
                } else {
                    arguments
                };
                if let Some(why) = invalid_object(&text) {
                    return Err(refused(format!("google's call of {name}: {why}")));
                }
                let input = serde_json::from_str(&text).unwrap_or_default();
                if !signature.is_empty() {
                    let step = json!({"type": "function_call", "signature": signature});
                    out.push(Piece::Think(String::new()));
                    out.push(Piece::Sign(packed(&step)));
                }
                self.has_call = true;
                out.push(Piece::Call { id, name, input });
            }
        }
        Ok(())
    }

    fn completed(&mut self, interaction: &Value, out: &mut Vec<Piece>) -> Result<(), Unsupported> {
        let status = s(interaction, "status").unwrap_or_default();
        let stop = match status {
            "completed" | "requires_action" => {
                // A step whose own stop was left out is whole all the same.
                for step in std::mem::take(&mut self.open).into_values() {
                    self.stop(step, out)?;
                }
                if self.has_call {
                    "tool_use"
                } else {
                    "end_turn"
                }
            }
            "incomplete" => "max_tokens",
            "failed" | "cancelled" => {
                let errors = arr(interaction, "errors").unwrap_or_default();
                return self.failed(errors, interaction, out);
            }
            other => {
                return Err(refused(format!(
                    "google left the reply unfinished ({other}); ask again"
                )));
            }
        };
        self.end(stop, interaction, out);
        Ok(())
    }

    fn end(&mut self, stop: &'static str, interaction: &Value, out: &mut Vec<Piece>) {
        self.ended = true;
        out.push(Piece::End {
            stop,
            usage: usage_of(interaction),
        });
    }

    /// An answer held back is a refusal; every other failure is one, in Google's words.
    fn failed(
        &mut self,
        errors: &[Value],
        interaction: &Value,
        out: &mut Vec<Piece>,
    ) -> Result<(), Unsupported> {
        let code = errors.iter().find_map(|e| s(e, "code")).unwrap_or_default();
        let named = code.trim().to_uppercase().replace('-', "_");
        if BLOCKED.contains(&named.as_str()) {
            self.end("refusal", interaction, out);
            return Ok(());
        }
        let said: Vec<&str> = errors.iter().filter_map(|e| s(e, "message")).collect();
        let said = if said.is_empty() {
            "the reply failed".to_owned()
        } else {
            said.join("; ")
        };
        Err(refused(in_known_words(format!("google [{code}]: {said}"))))
    }
}

/// The counts: cached tokens are part of the input here, and thoughts are no part of the output.
fn usage_of(interaction: &Value) -> Usage {
    let usage = interaction.get("usage").unwrap_or(&Value::Null);
    let count = |name: &str| n(usage, name).unwrap_or(0);
    let read = count("total_cached_tokens");
    Usage {
        input_tokens: count("total_input_tokens").saturating_sub(read),
        cache_read_input_tokens: read,
        cache_creation_input_tokens: 0,
        output_tokens: count("total_output_tokens") + count("total_thought_tokens"),
    }
}

struct InteractionsStream {
    reader: Reader,
    blocks: Option<Blocks>,
}

impl InteractionsStream {
    fn say(&mut self, pieces: Vec<Piece>) -> Vec<Bytes> {
        let mut out = Vec::new();
        for piece in pieces {
            let blocks = self.blocks.get_or_insert_with(|| {
                Blocks::new(
                    self.reader.model.as_deref().unwrap_or("google"),
                    self.reader.id.clone(),
                )
            });
            out.extend(match piece {
                Piece::Think(text) => blocks.thinking(&text),
                Piece::Sign(signature) => blocks.signature(&signature),
                Piece::Text(text) => blocks.text(&text),
                Piece::Call { id, name, input } => blocks.tool_use(&id, &name, &input),
                Piece::End { stop, usage } => blocks.end(stop, usage),
            });
        }
        out
    }
}

impl StreamTranslator for InteractionsStream {
    fn feed(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        let pieces = self.reader.feed(chunk);
        self.say(pieces)
    }

    fn finish(&mut self) -> Result<Vec<Bytes>, Unsupported> {
        let pieces = self.reader.finish()?;
        Ok(self.say(pieces))
    }
}

fn fresh_id() -> String {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let nth = MADE.fetch_add(1, Ordering::Relaxed).to_string();
    let now = crate::model::time::now_ms().to_string();
    stable_id("msg_", "google", &[&now, &nth])
}

/// A whole stream as one Anthropic message.
fn whole(stream: &[u8]) -> Result<Value, Unsupported> {
    let mut reader = Reader::default();
    let mut pieces = reader.feed(stream);
    pieces.extend(reader.finish()?);
    let mut content: Vec<Value> = Vec::new();
    let (mut stop, mut usage) = ("end_turn", Usage::default());
    for piece in pieces {
        match piece {
            Piece::Think(text) => add(&mut content, "thinking", &text),
            Piece::Sign(signature) => {
                if let Some(Value::Object(block)) = content.last_mut() {
                    block.insert("signature".to_owned(), json!(signature));
                }
            }
            Piece::Text(text) => add(&mut content, "text", &text),
            Piece::Call { id, name, input } => {
                content.push(json!({"type": "tool_use", "id": id, "name": name, "input": input}));
            }
            Piece::End {
                stop: why,
                usage: u,
            } => (stop, usage) = (why, u),
        }
    }
    Ok(json!({
        "id": reader.id, "type": "message", "role": "assistant",
        "model": reader.model.as_deref().unwrap_or("google"), "content": content,
        "stop_reason": stop, "stop_sequence": Value::Null, "usage": usage.json(),
    }))
}

/// More of the block that is being written, or a new one: a thought that is signed has ended.
fn add(content: &mut Vec<Value>, kind: &str, text: &str) {
    if let Some(Value::Object(block)) = content.last_mut()
        && block.get("type").and_then(Value::as_str) == Some(kind)
        && block.get("signature").is_none_or(|sign| sign == "")
        && let Some(Value::String(said)) = block.get_mut(kind)
    {
        said.push_str(text);
        return;
    }
    if kind == "thinking" {
        content.push(json!({"type": "thinking", "thinking": text, "signature": ""}));
    } else if !text.is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
}

#[cfg(test)]
#[path = "google_interactions_tests.rs"]
mod tests;
