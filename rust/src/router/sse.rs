//! A tap on a streamed Messages response.
//!
//! The bytes go to the client exactly as they came: the tap only reads. It
//! follows the server-sent events across chunk boundaries and keeps what the
//! ledger and the router need: the model, the token usage, the stop reason,
//! an `error` event, how many thinking blocks the API dropped, and whether the
//! final `message_delta` carried `safeguard_results` (auto mode's server check,
//! which must reach Claude Code untouched).

use serde_json::Value;

use crate::router::attribution::{AGENT_TOOLS, AgentCall, agent_call};

/// Where a usage object says how much of what it stored is kept for an hour.
const KEPT_AN_HOUR: &str = "/cache_creation/ephemeral_1h_input_tokens";

/// Token counts as the API reports them. `message_start` carries the input
/// side; `message_delta` carries cumulative output (and, on some models, the
/// final input counts too), so later values replace earlier ones.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    /// How many of those are kept for an hour; the others for five minutes.
    pub cache_hour_input_tokens: u64,
    pub cache_read_input_tokens: u64,
}

impl Usage {
    /// The counts as the ledger keeps them.
    #[must_use]
    pub const fn counted(&self) -> crate::router::ledger::Usage {
        crate::router::ledger::Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_read: self.cache_read_input_tokens,
            cache_creation: self.cache_creation_input_tokens,
            cache_hour: self.cache_hour_input_tokens,
        }
    }

    fn merge(&mut self, usage: &Value) {
        let take = |field: &str, into: &mut u64| {
            if let Some(n) = usage.get(field).and_then(Value::as_u64) {
                *into = n;
            }
        };
        take("input_tokens", &mut self.input_tokens);
        take("output_tokens", &mut self.output_tokens);
        take(
            "cache_creation_input_tokens",
            &mut self.cache_creation_input_tokens,
        );
        take("cache_read_input_tokens", &mut self.cache_read_input_tokens);
        if let Some(n) = usage.pointer(KEPT_AN_HOUR).and_then(Value::as_u64) {
            self.cache_hour_input_tokens = n;
        }
    }
}

/// What the tap saw by the end of the stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Seen {
    pub model: Option<String>,
    pub usage: Usage,
    /// Whether any event carried a `usage` object. A stream without one is
    /// unknown cost, never zero.
    pub usage_seen: bool,
    /// Whether the count of its output came, which is only at a reply's end: before that the
    /// start's is there, a zero or a one.
    pub is_counted: bool,
    /// The bytes of text, reasoning and input that it streamed.
    pub said: u64,
    pub stop_reason: Option<String>,
    /// The `error` event's `error.type` and `error.message`, if one came.
    pub error: Option<(String, String)>,
    /// Thinking blocks the API reports it dropped (see [`dropped_thinking`]).
    pub dropped_thinking: u64,
    /// Whether the final `message_delta` carried `safeguard_results`.
    pub safeguard_results: bool,
    /// Events whose data was not JSON: a new upstream format shows here.
    pub unreadable: u64,
}

impl Seen {
    /// The output of a reply that broke off, by its text: it was paid for, and nobody says how much
    /// it was. `None` when the reply said so itself, or streamed nothing.
    #[must_use]
    pub fn output_of_a_part(&self) -> Option<u64> {
        let is_part = !self.is_counted && self.said > 0;
        is_part.then(|| self.usage.output_tokens.max(self.said.div_ceil(4)))
    }
}

/// Longest line kept while waiting for its end; a longer one is skipped, not buffered without bound.
const LINE_CAP: usize = 4 << 20;

#[derive(Debug, Default)]
pub struct Tap {
    line: Vec<u8>,
    overlong: bool,
    event: Option<String>,
    data: String,
    seen: Seen,
    /// Agent (or Task) tool calls still streaming: the block's index and its input so far.
    agent_blocks: Vec<(u64, String)>,
    /// Agent calls whose input is complete, until the router takes them.
    agent_calls: Vec<AgentCall>,
}

impl Tap {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read one chunk of the stream. The caller forwards the same chunk unchanged.
    pub fn read(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if byte == b'\n' {
                if !self.overlong {
                    let line = std::mem::take(&mut self.line);
                    self.line_done(&line);
                }
                self.line.clear();
                self.overlong = false;
            } else if !self.overlong {
                self.line.push(byte);
                if self.line.len() > LINE_CAP {
                    self.overlong = true;
                    self.line = Vec::new();
                    self.seen.unreadable += 1;
                }
            }
        }
    }

    /// The end of the stream: an event still open (no blank line after it) is read too.
    #[must_use]
    pub fn finish(mut self) -> Seen {
        if !self.line.is_empty() && !self.overlong {
            let line = std::mem::take(&mut self.line);
            self.line_done(&line);
        }
        self.dispatch();
        self.seen
    }

    fn line_done(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            self.dispatch();
            return;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            self.seen.unreadable += 1;
            return;
        };
        let (field, value) = text
            .split_once(':')
            .map_or((text, ""), |(f, v)| (f, v.strip_prefix(' ').unwrap_or(v)));
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
    }

    fn dispatch(&mut self) {
        let data = std::mem::take(&mut self.data);
        let named = self.event.take();
        if data.is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            self.seen.unreadable += 1;
            return;
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(named)
            .unwrap_or_default();
        match kind.as_str() {
            "message_start" => {
                if let Some(message) = value.get("message") {
                    if let Some(model) = message.get("model").and_then(Value::as_str) {
                        self.seen.model = Some(model.to_owned());
                    }
                    self.usage(message.get("usage"));
                    self.seen.dropped_thinking = dropped_thinking(message);
                }
            }
            "message_delta" => {
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.seen.stop_reason = Some(reason.to_owned());
                }
                self.usage(value.get("usage"));
                self.seen.is_counted |= value.pointer("/usage/output_tokens").is_some();
                if value.get("safeguard_results").is_some()
                    || value.pointer("/delta/safeguard_results").is_some()
                {
                    self.seen.safeguard_results = true;
                }
            }
            "content_block_start" | "content_block_delta" | "content_block_stop" => {
                let kinds = ["/delta/text", "/delta/thinking", "/delta/partial_json"];
                let texts = kinds.iter().filter_map(|k| value.pointer(k)?.as_str());
                self.seen.said += texts.map(|t| t.len() as u64).sum::<u64>();
                self.agent_event(&kind, &value);
            }
            "error" => {
                let text = |field: &str| {
                    value
                        .pointer(field)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                self.seen.error = Some((text("/error/type"), text("/error/message")));
            }
            _ => {}
        }
    }

    /// Follow an Agent tool call's block: its start (by name), its input's JSON fragments, its
    /// end, when the call is complete and the subagent it starts can be expected. Claude Code
    /// may start the subagent before the message ends, so the call is ready at the block's end.
    fn agent_event(&mut self, kind: &str, value: &Value) {
        let Some(index) = value.get("index").and_then(Value::as_u64) else {
            return;
        };
        match kind {
            "content_block_start" => {
                let block = value.get("content_block");
                let named = block
                    .and_then(|b| b.get("name"))
                    .and_then(Value::as_str)
                    .is_some_and(|n| AGENT_TOOLS.contains(&n));
                if named
                    && block.and_then(|b| b.get("type")).and_then(Value::as_str) == Some("tool_use")
                {
                    let given = block
                        .and_then(|b| b.get("input"))
                        .filter(|i| i.as_object().is_some_and(|o| !o.is_empty()))
                        .map(Value::to_string)
                        .unwrap_or_default();
                    self.agent_blocks.push((index, given));
                }
            }
            "content_block_delta" => {
                let Some(fragment) = value.pointer("/delta/partial_json").and_then(Value::as_str)
                else {
                    return;
                };
                if let Some((_, json)) = self.agent_blocks.iter_mut().find(|(at, _)| *at == index)
                    && json.len() + fragment.len() <= LINE_CAP
                {
                    json.push_str(fragment);
                }
            }
            _ => {
                if let Some(at) = self.agent_blocks.iter().position(|(i, _)| *i == index) {
                    let (_, json) = self.agent_blocks.remove(at);
                    if let Some(call) = serde_json::from_str::<Value>(&json)
                        .ok()
                        .as_ref()
                        .and_then(agent_call)
                    {
                        self.agent_calls.push(call);
                    }
                }
            }
        }
    }

    /// The Agent calls completed since the last take.
    pub fn take_agent_calls(&mut self) -> Vec<AgentCall> {
        std::mem::take(&mut self.agent_calls)
    }

    fn usage(&mut self, usage: Option<&Value>) {
        if let Some(usage) = usage.filter(|u| u.is_object()) {
            self.seen.usage_seen = true;
            self.seen.usage.merge(usage);
        }
    }
}

/// What a whole (not streamed) reply said: Node's `readWholeUsage`. `None` when
/// it is not JSON; usage fields absent from a JSON reply read as zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Whole {
    pub model: Option<String>,
    pub usage: crate::router::ledger::Usage,
    pub dropped: u64,
}

#[must_use]
pub fn whole_usage(text: &[u8]) -> Option<Whole> {
    let body: Value = serde_json::from_slice(text).ok()?;
    let count = |field: &str| {
        body.pointer(&format!("/usage{field}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    Some(Whole {
        model: body.get("model").and_then(Value::as_str).map(str::to_owned),
        usage: crate::router::ledger::Usage {
            input: count("/input_tokens"),
            output: count("/output_tokens"),
            cache_read: count("/cache_read_input_tokens"),
            cache_creation: count("/cache_creation_input_tokens"),
            cache_hour: count(KEPT_AN_HOUR),
        },
        dropped: dropped_thinking(&body),
    })
}

/// How many thinking blocks a message says the API dropped from the request
/// (the `drop_block` binding): entries of `input_transformations` whose type
/// starts with `thinking_dropped`, as Node's sse.js counts them. Shared by the
/// stream's `message_start` and by a reply that came whole.
#[must_use]
pub fn dropped_thinking(message: &Value) -> u64 {
    let Some(list) = message
        .get("input_transformations")
        .and_then(Value::as_array)
    else {
        return 0;
    };
    let dropped = |one: &&Value| {
        one.get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.starts_with("thinking_dropped"))
    };
    list.iter().filter(dropped).count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"model\":\"m-1\",\"input_transformations\":[{\"type\":\"thinking_dropped\",\"reason\":\"organization_binding_mismatch\"},{\"type\":\"other\"}],\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":3000,\"cache_creation_input_tokens\":700,\"cache_creation\":{\"ephemeral_5m_input_tokens\":200,\"ephemeral_1h_input_tokens\":500},\"output_tokens\":1}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"h\u{e9}llo \u{2500}\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42},\"safeguard_results\":[{\"tool_use_id\":\"toolu_1\"}]}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    fn seen_in_chunks(size: usize) -> Seen {
        let mut tap = Tap::new();
        for chunk in STREAM.as_bytes().chunks(size) {
            tap.read(chunk);
        }
        tap.finish()
    }

    #[test]
    fn reads_usage_stop_reason_drops_and_the_safeguard_results_whatever_the_chunking() {
        let whole = seen_in_chunks(usize::MAX);
        assert_eq!(whole.model.as_deref(), Some("m-1"));
        assert_eq!(whole.usage.input_tokens, 12);
        assert_eq!(whole.usage.cache_read_input_tokens, 3000);
        let counted = whole.usage.counted();
        assert_eq!((counted.cache_creation, counted.cache_hour), (700, 500));
        assert_eq!(
            whole.usage.output_tokens, 42,
            "the delta's cumulative count replaces the start's"
        );
        assert!(whole.usage_seen);
        assert_eq!(whole.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(whole.dropped_thinking, 1);
        assert!(whole.safeguard_results);
        assert_eq!(whole.unreadable, 0);
        for size in [1, 2, 3, 7, 64] {
            assert_eq!(seen_in_chunks(size), whole, "chunks of {size} bytes");
        }
    }

    #[test]
    fn a_whole_reply_says_what_is_kept_for_an_hour() {
        let usage = |text: &str| whole_usage(text.as_bytes()).unwrap().usage;
        let split = usage(
            r#"{"usage":{"cache_creation_input_tokens":700,"cache_creation":{"ephemeral_1h_input_tokens":500}}}"#,
        );
        assert_eq!((split.cache_creation, split.cache_hour), (700, 500));
        let unsaid = usage(r#"{"usage":{"cache_creation_input_tokens":700}}"#);
        assert_eq!((unsaid.cache_creation, unsaid.cache_hour), (700, 0));
    }

    /// The shape Claude Code's main agent streams when it starts a subagent: a text block, then
    /// the Agent `tool_use` block with an empty input whose JSON arrives in fragments.
    const AGENT_STREAM: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-4-1\",\"usage\":{\"input_tokens\":5}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"Agent\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"description\\\": \\\"Find callers\\\", \\\"subagent_type\\\": \\\"Ex\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"plore\\\", \\\"prompt\\\": \\\"List every caller of rank::rank\\\"}\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":40}}\n\n",
    );

    #[test]
    fn hands_over_an_agent_call_when_its_block_ends_whatever_the_chunking() {
        for size in [1, 5, 64, usize::MAX] {
            let mut tap = Tap::new();
            let mut calls = Vec::new();
            for chunk in AGENT_STREAM.as_bytes().chunks(size) {
                tap.read(chunk);
                calls.extend(tap.take_agent_calls());
            }
            assert_eq!(
                calls,
                [AgentCall {
                    agent: "Explore".into(),
                    prompt: "List every caller of rank::rank".into()
                }],
                "chunks of {size} bytes"
            );
            assert_eq!(tap.finish().stop_reason.as_deref(), Some("tool_use"));
        }
    }

    #[test]
    fn keeps_an_error_event_and_a_crlf_stream() {
        let mut tap = Tap::new();
        tap.read(b"event: error\r\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\r\n\r\n");
        let seen = tap.finish();
        assert_eq!(
            seen.error,
            Some(("overloaded_error".into(), "Overloaded".into()))
        );
        assert!(!seen.usage_seen, "no usage: unknown, not zero");
    }

    #[test]
    fn counts_what_it_cannot_read_and_reads_an_unterminated_last_event() {
        let mut tap = Tap::new();
        tap.read(b"data: not json\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}");
        let seen = tap.finish();
        assert_eq!(seen.unreadable, 1);
        assert_eq!(seen.stop_reason.as_deref(), Some("end_turn"));
    }
}
