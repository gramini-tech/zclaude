//! Translators: Anthropic Messages in and out of a foreign provider's wire format.
//!
//! Each provider has a file with one [`super::Translator`](crate::providers::Translator).
//! This module holds what they share: the Anthropic SSE frame, the reader for the
//! provider's own SSE stream, the block state machine that turns a provider's parts into
//! Anthropic stream events, and the readers of an Anthropic request both reuse (system
//! prompt without the billing block, the names of earlier tool calls, image sources).
//!
//! The block state machine holds the rules the open-source proxies got wrong
//! (`LiteLLM` #47576, `CLIProxyAPI` #6778): a block closes only when another opens or the
//! message ends, a chunk that carries usage alone closes nothing, tool arguments are
//! whole and validated before they are reported, and every stream ends with
//! `message_delta` and `message_stop` or with [`crate::providers::StreamTranslator::finish`]
//! failing, which the driver answers with [`stream_error`].

pub mod gemini;
pub mod google_interactions;
pub mod openai_chat;
pub mod openai_responses;
mod tools;

use std::collections::HashMap;
use std::fmt::Write as _;

use bytes::Bytes;
use serde_json::{Value, json};

use super::Unsupported;

/// Claude Code's first system block: `x-anthropic-billing-header: cc_version=...`. Anthropic
/// strips it when unchanged; any other provider would read it as prompt text.
use crate::providers::wire::BILLING_PREFIX;

// ---------------------------------------------------------------------------------------
// Anthropic SSE.

/// One Anthropic server-sent event: `event: <name>` and its JSON `data`.
#[must_use]
pub fn frame(event: &str, data: &Value) -> Bytes {
    let mut out = String::with_capacity(96 + data.to_string().len());
    let _ = writeln!(out, "event: {event}\ndata: {data}\n");
    Bytes::from(out)
}

/// The `error` event for a failed stream. A translator never writes it: when
/// [`crate::providers::StreamTranslator::finish`] returns an error, the driver writes this.
#[must_use]
pub fn stream_error(failure: &Unsupported) -> Bytes {
    frame(
        "error",
        &json!({"type": "error", "error": {"type": "api_error", "message": failure.0}}),
    )
}

/// The usage an Anthropic message reports.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    /// Anthropic's `usage` object.
    #[must_use]
    pub fn json(self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "cache_creation_input_tokens": self.cache_creation_input_tokens,
            "cache_read_input_tokens": self.cache_read_input_tokens,
            "output_tokens": self.output_tokens,
        })
    }
}

// ---------------------------------------------------------------------------------------
// The provider's SSE stream.

/// Reads a provider's SSE stream as it arrives, any split between chunks, and hands out
/// each complete event's `data` payload. `event:`, `id:`, `retry:` lines and comments are
/// skipped; several `data:` lines of one event are joined with newlines.
#[derive(Debug, Default)]
pub struct Sse {
    buffer: Vec<u8>,
    data: Vec<String>,
}

impl Sse {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The `data` payloads of every event completed by these bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(nl) = self.buffer.iter().position(|&b| b == b'\n') {
            let line = self
                .buffer
                .get(..nl)
                .map_or_else(String::new, |l| String::from_utf8_lossy(l).into_owned());
            self.buffer.drain(..=nl);
            if let Some(event) = self.line(&line) {
                out.push(event);
            }
        }
        out
    }

    /// The event still buffered when the stream ended without its blank line.
    pub fn flush(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let rest = String::from_utf8_lossy(&self.buffer).into_owned();
        self.buffer.clear();
        for line in rest.lines() {
            if let Some(event) = self.line(line) {
                out.push(event);
            }
        }
        if let Some(event) = self.dispatch() {
            out.push(event);
        }
        out
    }

    /// One line; the event's payload when the line closed it.
    fn line(&mut self, line: &str) -> Option<String> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            return self.dispatch();
        }
        if let Some(data) = line.strip_prefix("data:") {
            self.data
                .push(data.strip_prefix(' ').unwrap_or(data).to_owned());
        }
        None
    }

    fn dispatch(&mut self) -> Option<String> {
        if self.data.is_empty() {
            return None;
        }
        let joined = self.data.join("\n");
        self.data.clear();
        Some(joined)
    }
}

// ---------------------------------------------------------------------------------------
// The block state machine.

/// Turns provider parts into Anthropic stream events for one message: `message_start` on
/// the first content, a block per text or `tool_use` run (reasoning
/// only where its provider wants it back: its signature then names that provider), and `message_delta` plus
/// `message_stop` once. A `tool_use` block stays open until the next block opens or the
/// message ends, so a usage-only chunk between them closes nothing.
#[derive(Debug)]
pub struct Blocks {
    model: String,
    message_id: String,
    open: Option<Kind>,
    next_index: u64,
    started: bool,
    ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Tool,
    Thinking,
}

impl Blocks {
    #[must_use]
    pub fn new(model: &str, message_id: String) -> Self {
        Self {
            model: model.to_owned(),
            message_id,
            open: None,
            next_index: 0,
            started: false,
            ended: false,
        }
    }

    #[must_use]
    pub const fn started(&self) -> bool {
        self.started
    }

    #[must_use]
    pub const fn ended(&self) -> bool {
        self.ended
    }

    /// `message_start`, once; later calls return nothing.
    pub fn start(&mut self, usage: Usage) -> Vec<Bytes> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        vec![frame(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.message_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": usage.json(),
                },
            }),
        )]
    }

    /// A run of text: continues the open text block or opens one.
    pub fn text(&mut self, text: &str) -> Vec<Bytes> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut out = self.ensure_started();
        if self.open != Some(Kind::Text) {
            self.open_block(Kind::Text, &json!({"type": "text", "text": ""}), &mut out);
        }
        out.push(frame(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": self.next_index - 1,
                    "delta": {"type": "text_delta", "text": text}}),
        ));
        out
    }

    /// A tool call, whole: the block opens with its id and name and receives its complete,
    /// validated `input` as one `input_json_delta`.
    pub fn tool_use(&mut self, id: &str, name: &str, input: &Value) -> Vec<Bytes> {
        let mut out = self.ensure_started();
        self.open_block(
            Kind::Tool,
            &json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
            &mut out,
        );
        out.push(frame(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": self.next_index - 1,
                    "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
        ));
        out
    }

    /// Reasoning that goes back to its provider later: opens a block of it (also for no text,
    /// when it is there for its signature alone), or goes on with the open one.
    pub fn thinking(&mut self, text: &str) -> Vec<Bytes> {
        let mut out = self.ensure_started();
        if self.open != Some(Kind::Thinking) {
            self.open_block(
                Kind::Thinking,
                &json!({"type": "thinking", "thinking": "", "signature": ""}),
                &mut out,
            );
        }
        if !text.is_empty() {
            out.push(self.delta(&json!({"type": "thinking_delta", "thinking": text})));
        }
        out
    }

    /// The open reasoning's signature, and its end. Nothing when none is open.
    pub fn signature(&mut self, signature: &str) -> Vec<Bytes> {
        if self.open != Some(Kind::Thinking) {
            return Vec::new();
        }
        let mut out = vec![self.delta(&json!({"type": "signature_delta", "signature": signature}))];
        self.close(&mut out);
        out
    }

    fn delta(&self, delta: &Value) -> Bytes {
        frame(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": self.next_index - 1, "delta": delta}),
        )
    }

    /// The open block's `content_block_stop`, then `message_delta` with the stop reason and
    /// the final usage, then `message_stop`. Once; later calls return nothing. A message
    /// that never started gets its `message_start` first.
    pub fn end(&mut self, stop_reason: &str, usage: Usage) -> Vec<Bytes> {
        if self.ended {
            return Vec::new();
        }
        let mut out = self.ensure_started();
        self.close(&mut out);
        self.ended = true;
        out.push(frame(
            "message_delta",
            &json!({"type": "message_delta",
                    "delta": {"stop_reason": stop_reason, "stop_sequence": Value::Null},
                    "usage": usage.json()}),
        ));
        out.push(frame("message_stop", &json!({"type": "message_stop"})));
        out
    }

    fn ensure_started(&mut self) -> Vec<Bytes> {
        if self.started {
            return Vec::new();
        }
        self.start(Usage::default())
    }

    fn open_block(&mut self, kind: Kind, content_block: &Value, out: &mut Vec<Bytes>) {
        self.close(out);
        out.push(frame(
            "content_block_start",
            &json!({"type": "content_block_start", "index": self.next_index,
                    "content_block": content_block}),
        ));
        self.next_index += 1;
        self.open = Some(kind);
    }

    fn close(&mut self, out: &mut Vec<Bytes>) {
        if self.open.take().is_some() {
            out.push(frame(
                "content_block_stop",
                &json!({"type": "content_block_stop", "index": self.next_index - 1}),
            ));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Reading JSON objects without indexing them (the crate forbids `[..]` on a value).

fn s<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn n(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn arr<'a>(value: &'a Value, key: &str) -> Option<&'a [Value]> {
    value.get(key).and_then(Value::as_array).map(Vec::as_slice)
}

fn flag(value: &Value, key: &str) -> bool {
    matches!(value.get(key), Some(Value::Bool(true)))
}

// ---------------------------------------------------------------------------------------
// Reading an Anthropic request.

/// The system prompt as one text, the billing block dropped when it is the first block.
/// A system block that is not text cannot be sent anywhere: an explicit error.
///
/// # Errors
///
/// A system block is not a text block.
pub fn system_text(body: &Value) -> Result<Option<String>, Unsupported> {
    match body.get("system") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Array(blocks)) => {
            let mut texts = Vec::new();
            for (i, block) in blocks.iter().enumerate() {
                if i == 0 && block.get("type").and_then(Value::as_str) == Some("text") {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.trim_start().starts_with(BILLING_PREFIX) {
                        continue;
                    }
                }
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            texts.push(text.to_owned());
                        }
                    }
                    other => {
                        return Err(Unsupported(format!(
                            "system block of type {other:?} has no translation"
                        )));
                    }
                }
            }
            Ok(Some(texts.join("\n\n")))
        }
        Some(_) => Err(Unsupported("system is neither text nor blocks".to_owned())),
    }
}

/// The name of every `tool_use` id in the messages, in order of first appearance.
#[must_use]
pub fn tool_names(messages: &[Value]) -> HashMap<&str, &str> {
    messages
        .iter()
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|b| {
            let id = b.get("id").and_then(Value::as_str)?;
            let name = b.get("name").and_then(Value::as_str)?;
            Some((id, name))
        })
        .collect()
}

/// An image or document block's bytes: `(media type, base64 data)`. A URL source gives
/// `(media type, url)`. `None` for anything else.
#[must_use]
pub fn blob(block: &Value) -> Option<(String, String)> {
    let source = block.get("source")?;
    match source.get("type").and_then(Value::as_str)? {
        "base64" => Some((
            source.get("media_type")?.as_str()?.to_owned(),
            source.get("data")?.as_str()?.to_owned(),
        )),
        "url" => Some((
            source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/jpeg")
                .to_owned(),
            source.get("url")?.as_str()?.to_owned(),
        )),
        _ => None,
    }
}

/// The text of a content value: a string, or the text blocks of an array.
#[must_use]
pub fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    }
}

/// The text of a `tool_result`'s `content`: a string as it is, text blocks joined.
#[must_use]
pub fn text_content(content: &Value) -> String {
    texts(content).join("\n")
}

/// The reason a JSON object does not hold together as tool input: the text is not JSON,
/// or not an object.
#[must_use]
pub fn invalid_object(text: &str) -> Option<String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(_)) => None,
        Ok(_) => Some(format!("tool arguments are JSON but not an object: {text}")),
        Err(e) => Some(format!(
            "tool arguments are not complete JSON ({e}): {text}"
        )),
    }
}

/// A hex id for an Anthropic message or tool use: `prefix` and 24 hex digits of the
/// SHA-256 of the session and what the id names.
#[must_use]
pub fn stable_id(prefix: &str, session: &str, parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(session.as_bytes());
    for part in parts {
        hash.update([0]);
        hash.update(part.as_bytes());
    }
    let digest = hash.finalize();
    let mut id = String::with_capacity(prefix.len() + 24);
    id.push_str(prefix);
    for byte in digest.get(..12).unwrap_or_default() {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// What the translators' tests share: the fixtures and the readers of Anthropic SSE.
#[cfg(test)]
pub(super) mod testkit {
    use bytes::Bytes;
    use serde_json::{Value, json};

    use crate::providers::{StreamTranslator, Unsupported};

    /// A fixture's JSON (`include_str!` is written at the call: the path is relative to
    /// the file that holds the test).
    pub fn parse(text: &str) -> Value {
        serde_json::from_str(text).unwrap_or_else(|e| panic!("fixture: {e}"))
    }

    /// A whole wire given to a stream in one piece.
    pub fn streamed(
        mut stream: Box<dyn StreamTranslator>,
        wire: &str,
    ) -> (Vec<Bytes>, Result<(), Unsupported>) {
        let mut frames = stream.feed(wire.as_bytes());
        let end = stream.finish().map(|tail| frames.extend(tail));
        (frames, end)
    }

    /// Every frame as text, joined.
    pub fn text_of(frames: &[Bytes]) -> String {
        frames
            .iter()
            .map(|f| String::from_utf8_lossy(f).into_owned())
            .collect()
    }

    /// The content blocks and the `message_delta` a client would put together.
    pub fn assembled(frames: &[Bytes]) -> (Vec<Value>, Value) {
        let mut content: Vec<Value> = Vec::new();
        let mut arguments: Vec<String> = Vec::new();
        let mut end = Value::Null;
        for (name, data) in events(frames) {
            match name.as_str() {
                "content_block_start" => {
                    content.push(data["content_block"].clone());
                    arguments.push(String::new());
                }
                "content_block_delta" => {
                    let at = usize::try_from(data["index"].as_u64().unwrap()).unwrap();
                    let delta = &data["delta"];
                    for (from, to) in [
                        ("text", "text"),
                        ("thinking", "thinking"),
                        ("signature", "signature"),
                    ] {
                        if let Some(more) = delta[from].as_str() {
                            let all =
                                format!("{}{more}", content[at][to].as_str().unwrap_or_default());
                            content[at][to] = json!(all);
                        }
                    }
                    arguments[at].push_str(delta["partial_json"].as_str().unwrap_or_default());
                }
                "message_delta" => end = data,
                _ => {}
            }
        }
        for (block, text) in content.iter_mut().zip(arguments) {
            if !text.is_empty() {
                block["input"] = serde_json::from_str(&text).unwrap();
            }
        }
        (content, end)
    }

    /// `(event, data)` of every frame.
    pub fn events(frames: &[Bytes]) -> Vec<(String, Value)> {
        frames
            .iter()
            .map(|frame| {
                let text = String::from_utf8_lossy(frame);
                let mut lines = text.lines();
                let event = lines
                    .next()
                    .and_then(|l| l.strip_prefix("event: "))
                    .unwrap_or_else(|| panic!("frame without an event: {text}"))
                    .to_owned();
                let data = lines
                    .next()
                    .and_then(|l| l.strip_prefix("data: "))
                    .unwrap_or_else(|| panic!("frame without data: {text}"));
                (
                    event,
                    serde_json::from_str(data).unwrap_or_else(|e| panic!("{e}: {data}")),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_sse_event_survives_every_split_of_its_bytes() {
        let wire =
            b": stream start\r\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: two\n\n";
        for cut in 0..=wire.len() {
            let mut sse = Sse::new();
            let mut got = sse.push(&wire[..cut]);
            got.extend(sse.push(&wire[cut..]));
            got.extend(sse.flush());
            assert_eq!(
                got,
                vec!["{\"a\":\n1}".to_owned(), "two".to_owned()],
                "cut {cut}"
            );
        }
    }

    #[test]
    fn reasoning_ends_with_its_signature_before_the_words_begin() {
        let mut blocks = Blocks::new("m", "id".to_owned());
        let mut out = blocks.thinking("a");
        out.extend(blocks.signature("s"));
        assert_eq!(blocks.signature("again"), Vec::<Bytes>::new());
        out.extend(blocks.text("b"));
        let seen: Vec<(String, u64)> = out
            .iter()
            .filter_map(|frame| {
                let data = std::str::from_utf8(frame).unwrap().split_once("data: ")?.1;
                let event: Value = serde_json::from_str(data.trim()).unwrap();
                Some((event["type"].as_str()?.to_owned(), event["index"].as_u64()?))
            })
            .collect();
        let expected = [
            ("content_block_start", 0),
            ("content_block_delta", 0),
            ("content_block_delta", 0),
            ("content_block_stop", 0),
            ("content_block_start", 1),
            ("content_block_delta", 1),
        ];
        assert_eq!(seen, expected.map(|(kind, n)| (kind.to_owned(), n)));
    }

    #[test]
    fn a_frame_is_an_event_and_its_data() {
        let bytes = frame("ping", &json!({"type": "ping"}));
        assert_eq!(
            bytes,
            Bytes::from_static(b"event: ping\ndata: {\"type\":\"ping\"}\n\n")
        );
    }

    #[test]
    fn the_billing_block_goes_only_when_it_is_first() {
        let body = json!({"system": [
            {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0", "cache_control": {"type": "ephemeral"}},
            {"type": "text", "text": "You are Claude Code."},
            {"type": "text", "text": "x-anthropic-billing-header: keep me, I am not first"}
        ]});
        assert_eq!(
            system_text(&body).unwrap().unwrap(),
            "You are Claude Code.\n\nx-anthropic-billing-header: keep me, I am not first"
        );
        assert_eq!(
            system_text(&json!({"system": "plain"})).unwrap().unwrap(),
            "plain"
        );
        assert_eq!(system_text(&json!({})).unwrap(), None);
        assert!(system_text(&json!({"system": [{"type": "image"}]})).is_err());
    }

    #[test]
    fn tool_names_reads_every_earlier_call() {
        let messages = vec![
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Read"}]}),
            json!({"role": "user", "content": [{"type": "text", "text": "x"}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t2", "name": "Grep"}]}),
        ];
        let names = tool_names(&messages);
        assert_eq!(names.get("t1"), Some(&"Read"));
        assert_eq!(names.get("t2"), Some(&"Grep"));
    }

    #[test]
    fn a_usage_only_step_closes_nothing() {
        let mut blocks = Blocks::new("m", "msg_1".to_owned());
        let mut out = blocks.start(Usage::default());
        out.extend(blocks.tool_use("t1", "Read", &json!({"file_path": "/a"})));
        // The usage-only chunk calls no block method: nothing is emitted, the block is open.
        assert!(blocks.started());
        assert!(!blocks.ended());
        out.extend(blocks.end(
            "tool_use",
            Usage {
                output_tokens: 9,
                ..Usage::default()
            },
        ));
        let text = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect::<String>();
        assert_eq!(
            text.matches("event: content_block_stop").count(),
            1,
            "one block, one stop:\n{text}"
        );
        assert!(
            text.contains("\"stop_reason\":\"tool_use\"") && text.contains("\"output_tokens\":9")
        );
        assert!(text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
        assert!(
            blocks.end("end_turn", Usage::default()).is_empty(),
            "ends once"
        );
    }

    #[test]
    fn consecutive_parts_of_a_kind_share_a_block() {
        let mut blocks = Blocks::new("m", "msg_1".to_owned());
        let mut out = blocks.text("a");
        out.extend(blocks.text("b"));
        out.extend(blocks.tool_use("t", "Read", &json!({"file_path": "/a"})));
        out.extend(blocks.text("c"));
        out.extend(blocks.end("end_turn", Usage::default()));
        let text = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect::<String>();
        assert_eq!(text.matches("event: content_block_start").count(), 3);
        let events = super::testkit::events(&out);
        let indexes: Vec<u64> = events
            .iter()
            .filter(|(name, _)| name == "content_block_delta")
            .map(|(_, data)| data.get("index").unwrap().as_u64().unwrap())
            .collect();
        assert_eq!(
            indexes,
            [0, 0, 1, 2],
            "a and b in block 0, the tool in block 1, c in block 2:\n{text}"
        );
        assert_eq!(text.matches("event: message_start").count(), 1);
    }

    #[test]
    fn a_stable_id_is_the_same_for_the_same_call_and_differs_elsewhere() {
        let a = stable_id("toolu_", "s1", &["Read", "0", "{\"p\":1}"]);
        assert_eq!(a, stable_id("toolu_", "s1", &["Read", "0", "{\"p\":1}"]));
        assert_ne!(a, stable_id("toolu_", "s2", &["Read", "0", "{\"p\":1}"]));
        assert_ne!(a, stable_id("toolu_", "s1", &["Read", "1", "{\"p\":1}"]));
        assert_eq!(a.get(..6), Some("toolu_"));
        assert_eq!(a.len(), 6 + 24);
    }

    #[test]
    fn tool_input_must_be_a_complete_json_object() {
        assert_eq!(invalid_object("{\"a\":1}"), None);
        assert!(invalid_object("{\"a\":").is_some());
        assert!(invalid_object("[1]").is_some());
        assert!(invalid_object("").is_some());
    }
}
