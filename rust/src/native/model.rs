//! One question to a model, through the router: the reply as it streams, and whole at its end.
//! The router renews logins, retries and changes accounts; what is left to handle here is a
//! stream that breaks off, one that falls silent, and an answer that says no.

use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use serde_json::Value;

use super::cancel::Cancel;
use super::wake::now_ms;
use crate::harness::Models;
use crate::providers::keyed::models::Used;
use crate::session::event::{Call, Fault, Kept, Part, Stop};
use crate::session::ids::{ItemId, RequestId};
use crate::session::live::{Called, Delta, DeltaOf, Input, Live};

/// Without a byte of content for this long, the stream is dead. Keep-alive lines do not count.
const SILENCE: Duration = Duration::from_secs(300);
/// How often a broken stream is asked again.
const TRIES: u32 = 3;
/// How long a daemon may be away, and how often it is dialled meanwhile.
const AWAY: Duration = Duration::from_mins(10);
const REDIAL: Duration = Duration::from_secs(1);
/// Room that comes back within this is waited for here, for as long as a daemon that is away: many
/// teams on one plan are held back for a minute at a time. For later room the turn ends.
const SOON_MS: u64 = 120_000;
/// Those that were held back together do not all come back in the same moment.
const SPREAD_MS: u64 = 5000;

/// The header that names plans whose program cannot be used now.
pub const WITHOUT: &str = "x-cdeck-without";

#[derive(Debug, Clone)]
pub struct Model {
    client: reqwest::Client,
    at: Models,
    silence: Duration,
    /// What it is asked for, where that is no turn of the session's own.
    why: Option<&'static str>,
    /// The tokens of what is asked, where the session has counted them.
    size: Option<u64>,
    /// The plans whose program gave nothing here a moment ago, so that others are asked.
    pub without: Option<String>,
}

/// A model's whole reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub parts: Vec<Part>,
    pub stop: Stop,
    pub served: Served,
    /// Where the program that gave it keeps the conversation, when one did.
    pub kept: Option<Kept>,
}

/// Who answered, and how full its window is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Served {
    /// Its name, as its provider gives it.
    pub model: String,
    /// What it takes and gives at most, where the router knows it.
    pub window: Option<u64>,
    pub output: Option<u64>,
    /// The tokens of this request and its reply; none where its provider does not count them.
    pub used: Option<Used>,
    /// The model that was asked, where its safeguards flagged the request and this one went on.
    pub instead_of: Option<String>,
}

/// Why there is no reply.
#[derive(Debug, Clone, PartialEq)]
pub enum NoReply {
    /// Stopped by the person, with what had come.
    Cancelled(Vec<Part>),
    /// The conversation does not fit the model.
    TooLong,
    /// The daemon names a plan that only its maker's own program may use.
    Program(String),
    Failed(Fault),
}

/// How one try ended short of a reply.
pub enum Broken {
    /// Worth asking again.
    Cut(String),
    /// Nobody was there to ask.
    Away(String),
    /// No account has room now, and the fault says when one may.
    Full(Fault),
    For(NoReply),
}

impl Model {
    #[must_use]
    pub fn new(at: Models) -> Self {
        Self {
            client: at.client(),
            at,
            silence: SILENCE,
            why: None,
            size: None,
            without: None,
        }
    }

    /// The same, for something that is no turn of the session: the ledger says what for.
    #[must_use]
    pub fn for_a(mut self, why: &'static str) -> Self {
        self.why = Some(why);
        self
    }

    /// The same, for a request of so many tokens. The daemon can only guess them from bytes, and
    /// its guess grows past a window that the conversation still fits.
    #[must_use]
    pub const fn of_size(mut self, tokens: u64) -> Self {
        self.size = Some(tokens);
        self
    }

    /// The daemon that it asks.
    #[must_use]
    pub const fn at(&self) -> &Models {
        &self.at
    }

    /// The kind of session that asks; see [`Models::agent`].
    #[must_use]
    pub const fn agent(&self) -> Option<&String> {
        self.at.agent.as_ref()
    }

    /// Ask, showing the words on `live` as they come.
    pub async fn ask(
        &self,
        body: String,
        item: &ItemId,
        request: &RequestId,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        let body = bytes::Bytes::from(body);
        let mut tried = 0;
        // Nobody answers: that is no reply that broke off, and is waited for.
        let mut away: Option<Instant> = None;
        let mut full: Option<Instant> = None;
        loop {
            let mut reader = Reader {
                // Reasoning that is billed and never mentioned looks the same: asked once more,
                // the reply is taken as it is.
                doubts: tried == 0,
                ..Reader::default()
            };
            let ended = tokio::select! {
                ended = self.one(body.clone(), item, request, live, &mut reader) => ended,
                () = cancel.cancelled() => {
                    return Err(NoReply::Cancelled(reader.so_far()));
                }
            };
            let wait = match ended {
                Ok(reply) => return Ok(reply),
                Err(Broken::For(why)) => return Err(why),
                Err(Broken::Away(why)) => {
                    let since = away.get_or_insert_with(|| {
                        tracing::warn!(%why, "the daemon is away");
                        live.send(Delta {
                            item: item.clone(),
                            of: DeltaOf::Again(why.clone()),
                        });
                        Instant::now()
                    });
                    if since.elapsed() > AWAY {
                        return Err(NoReply::Failed(
                            Fault::new(format!("The daemon stayed away: {why}")).with_next(
                                "Start it with `cdeck router start`, then say anything to go on.",
                            ),
                        ));
                    }
                    REDIAL
                }
                Err(Broken::Full(fault)) => {
                    let begun = full.is_some();
                    let since = full.get_or_insert_with(Instant::now);
                    let wait = fault.again_ms.map(|at| at.saturating_sub(now_ms()));
                    let Some(wait) = wait.filter(|ms| *ms <= SOON_MS && since.elapsed() < AWAY)
                    else {
                        return Err(NoReply::Failed(fault));
                    };
                    if !begun {
                        live.send(Delta {
                            item: item.clone(),
                            of: DeltaOf::Again(fault.what),
                        });
                    }
                    let own = request.as_str().bytes().map(u64::from).sum::<u64>() * 97;
                    Duration::from_millis(wait + own % SPREAD_MS)
                }
                Err(Broken::Cut(why)) => {
                    away = None;
                    tried += 1;
                    tracing::warn!(%why, tried, "a model's reply broke off");
                    if tried == TRIES {
                        return Err(NoReply::Failed(
                            Fault::new(format!("The model's reply broke off {TRIES} times: {why}"))
                                .with_next("Say anything to try again."),
                        ));
                    }
                    live.send(Delta {
                        item: item.clone(),
                        of: DeltaOf::Again(why),
                    });
                    Duration::from_millis(500 << tried)
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = cancel.cancelled() => return Err(NoReply::Cancelled(reader.so_far())),
            }
        }
    }

    /// The account the session was started on, what it asks for and how much that is, as the
    /// daemon reads them.
    fn on(&self) -> reqwest::header::HeaderMap {
        let named = self.at.profile.as_deref();
        let size = self.size.map(|tokens| tokens.to_string());
        [
            ("x-cdeck-profile", named),
            ("x-cdeck-why", self.why),
            ("x-cdeck-agent", self.at.agent.as_deref()),
            ("x-cdeck-size", size.as_deref()),
            (WITHOUT, self.without.as_deref()),
        ]
        .into_iter()
        .filter_map(|(name, said)| Some((name.parse().ok()?, said?.parse().ok()?)))
        .collect()
    }

    async fn one(
        &self,
        body: bytes::Bytes,
        item: &ItemId,
        request: &RequestId,
        live: &Live,
        reader: &mut Reader,
    ) -> Result<Reply, Broken> {
        let response = self
            .client
            .post(format!("{}/v1/messages", self.at.base))
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("x-cdeck-token", &self.at.ticket)
            .header("x-cdeck-request", request.as_str())
            .headers(self.on())
            .body(body)
            .send()
            .await
            .map_err(|error| {
                let why = format!("the daemon did not answer: {error}");
                if error.is_connect() {
                    Broken::Away(why)
                } else {
                    Broken::Cut(why)
                }
            })?;
        let status = response.status();
        let plan = response.headers().get("x-cdeck-program");
        if let Some(plan) = plan.and_then(|name| name.to_str().ok()) {
            return Err(Broken::For(NoReply::Program(plan.to_owned())));
        }
        let said = |name: &str| response.headers().get(name)?.to_str().ok()?.parse().ok();
        if !status.is_success() {
            let again_ms = said("x-cdeck-again");
            let text = response.text().await.unwrap_or_default();
            return Err(refusal(status.as_u16(), &text, again_ms));
        }
        reader.served.window = said("x-cdeck-window");
        reader.served.output = said("x-cdeck-output");
        let mut chunks = response.bytes_stream();
        let mut lines = Lines::default();
        let mut until = tokio::time::Instant::now() + self.silence;
        loop {
            let chunk = tokio::time::timeout_at(until, chunks.next())
                .await
                .map_err(|_| Broken::Cut("nothing came for too long".to_owned()))?;
            let Some(chunk) = chunk else {
                return Err(Broken::Cut("the stream ended early".to_owned()));
            };
            let chunk = chunk.map_err(|error| Broken::Cut(error.to_string()))?;
            for data in lines.take(&chunk) {
                let Ok(event) = serde_json::from_slice::<Value>(&data) else {
                    return Err(Broken::Cut("a part of the stream was no JSON".to_owned()));
                };
                match reader.take(&event)? {
                    Step::Nothing => continue,
                    Step::Content(None) => {}
                    Step::Content(Some(of)) => live.send(Delta {
                        item: item.clone(),
                        of,
                    }),
                    Step::End(reply) => return Ok(reply),
                }
                until = tokio::time::Instant::now() + self.silence;
            }
        }
    }
}

/// Whether an error's words say that the conversation does not fit the model.
fn says_too_long(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "too long",
        "context length",
        "context window",
        "maximum context",
    ]
    .iter()
    .any(|says| lower.contains(says))
}

/// What an answer that is no stream means.
fn refusal(status: u16, text: &str, again_ms: Option<u64>) -> Broken {
    let message = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.pointer("/error/message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| text.trim().chars().take(300).collect());
    if matches!(status, 400 | 413) && says_too_long(&message) {
        return Broken::For(NoReply::TooLong);
    }
    let what = if message.is_empty() {
        format!("The model's server answered {status}.")
    } else {
        message
    };
    let mut fault = Fault::new(what);
    fault.again_ms = again_ms;
    if again_ms.is_some() {
        Broken::Full(fault)
    } else {
        Broken::For(NoReply::Failed(fault))
    }
}

/// The `data:` lines of a stream, whatever the pieces it comes in.
#[derive(Debug, Default)]
struct Lines {
    left: Vec<u8>,
}

impl Lines {
    fn take(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.left.extend_from_slice(chunk);
        let Some(end) = self.left.iter().rposition(|b| *b == b'\n') else {
            return Vec::new();
        };
        let rest = self.left.split_off(end + 1);
        let whole = std::mem::replace(&mut self.left, rest);
        whole
            .split(|b| *b == b'\n')
            .filter_map(|line| line.strip_prefix(b"data:"))
            .map(|data| data.trim_ascii().to_vec())
            .filter(|data| !data.is_empty() && data != b"[DONE]")
            .collect()
    }
}

pub enum Step {
    /// A sign of life without content.
    Nothing,
    Content(Option<DeltaOf>),
    End(Reply),
}

/// Puts a reply together from its events.
#[derive(Debug, Default)]
pub struct Reader {
    parts: Vec<Building>,
    stop: Option<String>,
    served: Served,
    used: Used,
    /// Whether a reply that seems cut is refused.
    doubts: bool,
}

/// A reply billed for this many tokens more than its words can be was cut on its way.
const MISSING: u64 = 1000;
/// The tags in which models are taught to write a call.
const CALL_TAGS: [&str; 6] = [
    "invoke",
    "tool_call",
    "tool_calls",
    "function",
    "function_call",
    "function_calls",
];

/// A part, and the text of a call's arguments, which are parsed once, at its end.
#[derive(Debug)]
struct Building {
    index: u64,
    part: Part,
    arguments: String,
    /// How many blanks the arguments end with so far.
    blanks: usize,
}

/// A model that writes this many blanks in a row into a call's arguments does not stop by itself:
/// one was seen to write a million. JSON needs none, and in its strings they are written as `\n`.
const BLANKS: usize = 1000;
/// What is kept of arguments that are no JSON: every later request would carry them.
const KEPT: usize = 2000;

impl Building {
    fn new(index: u64, part: Part) -> Self {
        Self {
            index,
            part,
            arguments: String::new(),
            blanks: 0,
        }
    }

    /// What there is to show of it when it has just begun.
    fn begins(&self) -> Option<DeltaOf> {
        let Part::Call(Call { id, name, .. }) = &self.part else {
            return None;
        };
        let (id, name) = (id.clone(), name.clone());
        Some(DeltaOf::Call(Called { id, name }))
    }

    /// Take more of it; what there is to show of that.
    fn grow(&mut self, delta: &Value) -> Option<DeltaOf> {
        let field = |name: &str| delta.get(name).and_then(Value::as_str);
        match &mut self.part {
            Part::Text { text } => {
                let more = field("text")?;
                text.push_str(more);
                Some(DeltaOf::Text(more.to_owned()))
            }
            Part::Thinking {
                thinking,
                signature,
            } => {
                if let Some(more) = field("signature") {
                    signature.push_str(more);
                }
                let more = field("thinking")?;
                thinking.push_str(more);
                Some(DeltaOf::Thinking(more.to_owned()))
            }
            Part::Call(call) => {
                let more = field("partial_json")?;
                self.arguments.push_str(more);
                let ending = more.len() - more.trim_end().len();
                self.blanks = if ending == more.len() {
                    self.blanks + ending
                } else {
                    ending
                };
                Some(DeltaOf::Input(Input {
                    call: call.id.clone(),
                    more: more.to_owned(),
                }))
            }
            Part::RedactedThinking { .. } | Part::Other(_) => None,
        }
    }
}

/// What the model's server reports in the middle of a reply.
fn reported(event: &Value) -> Broken {
    let why = event.pointer("/error/message").and_then(Value::as_str);
    let why = why.unwrap_or("the model's server reported an error");
    if says_too_long(why) {
        Broken::For(NoReply::TooLong)
    } else {
        Broken::Cut(why.to_owned())
    }
}

impl Reader {
    /// Whether anything of a reply is there.
    #[must_use]
    pub const fn has_begun(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn take(&mut self, event: &Value) -> Result<Step, Broken> {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(model) = event.pointer("/message/model").and_then(Value::as_str) {
                    model.clone_into(&mut self.served.model);
                }
                self.counts(event.pointer("/message/usage"));
                Ok(Step::Nothing)
            }
            Some("content_block_start") => {
                let block = event.get("content_block").cloned().unwrap_or_default();
                let part: Part = serde_json::from_value(block)
                    .map_err(|e| Broken::Cut(format!("a part of the reply is odd: {e}")))?;
                let part = Building::new(index, part);
                let begins = part.begins();
                self.parts.push(part);
                Ok(Step::Content(begins))
            }
            Some("content_block_delta") => {
                let delta = event.get("delta").cloned().unwrap_or_default();
                let grown = self.grow(index, &delta);
                if self.parts.iter().any(|part| part.blanks > BLANKS) {
                    // The call is answered as one that cannot be read, which gets the model out of it.
                    self.stop = Some("tool_use".to_owned());
                    return self.end().map(Step::End);
                }
                Ok(Step::Content(grown))
            }
            Some("message_delta") => {
                if let Some(stop) = event.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop = Some(stop.to_owned());
                }
                self.counts(event.get("usage"));
                Ok(Step::Content(None))
            }
            Some("message_stop") => self.end().map(Step::End),
            Some("error") => Err(reported(event)),
            _ => Ok(Step::Nothing),
        }
    }

    fn counts(&mut self, usage: Option<&Value>) {
        if let Some(usage) = usage {
            self.used = self.used.then(Used::said(usage));
        }
    }

    fn grow(&mut self, index: u64, delta: &Value) -> Option<DeltaOf> {
        let mut parts = self.parts.iter_mut().rev();
        parts.find(|part| part.index == index)?.grow(delta)
    }

    /// What had come when the person stopped it: text only.
    #[must_use]
    pub fn so_far(self) -> Vec<Part> {
        words_only(self.parts.into_iter().map(|b| b.part).collect())
    }

    fn end(&mut self) -> Result<Reply, Broken> {
        let mut parts = Vec::new();
        let (mut bytes, mut has_reasoning) = (0, false);
        for building in std::mem::take(&mut self.parts) {
            let Building {
                part, arguments, ..
            } = building;
            bytes += arguments.len();
            match &part {
                Part::Text { text } => bytes += text.len(),
                Part::Call(_) => {}
                // Billed whole and shown in part, or not at all.
                _ => has_reasoning = true,
            }
            parts.push(match part {
                Part::Call(call) => Part::Call(with_arguments(call, &arguments)),
                part => part,
            });
        }
        let speaks = parts.iter().any(|p| match p {
            Part::Text { text } => !text.trim().is_empty(),
            Part::Call(_) => true,
            _ => false,
        });
        let has_calls = parts.iter().any(|p| matches!(p, Part::Call(_)));
        let stop = match self.stop.as_deref() {
            Some("refusal") => Stop::Refused,
            Some("max_tokens") => Stop::Length,
            Some("model_context_window_exceeded") => Stop::TooLong,
            Some("pause_turn") => Stop::Paused,
            _ if !speaks => Stop::Empty,
            // By what is there: some servers say `end_turn` after a call.
            _ if has_calls => Stop::Calls,
            Some(_)
                if parts
                    .iter()
                    .rev()
                    .find_map(words)
                    .is_some_and(ends_in_a_call) =>
            {
                Stop::Written
            }
            Some(_) => Stop::Done,
            None => return Err(Broken::Cut("the reply has no end marker".to_owned())),
        };
        // No token is shorter than a byte.
        if self.doubts && !has_reasoning && self.used.output > bytes as u64 + MISSING {
            return Err(Broken::Cut(format!(
                "{} tokens were answered and {bytes} bytes came",
                self.used.output
            )));
        }
        let served = Served {
            used: Some(self.used).filter(|used| used.asked() > 0),
            ..std::mem::take(&mut self.served)
        };
        Ok(Reply {
            parts,
            stop,
            served,
            kept: None,
        })
    }
}

/// The parts that are words.
#[must_use]
pub fn words_only(mut parts: Vec<Part>) -> Vec<Part> {
    parts.retain(|p| matches!(p, Part::Text { text } if !text.trim().is_empty()));
    parts
}

/// The key a call's input has when its arguments were no JSON: the tool answers with the text.
pub const UNREADABLE: &str = "_unreadable";

fn with_arguments(mut call: Call, arguments: &str) -> Call {
    if !arguments.trim().is_empty() {
        call.input = serde_json::from_str(arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| {
                let end = arguments.floor_char_boundary(KEPT);
                let kept = arguments.get(..end).unwrap_or_default().trim_end();
                serde_json::json!({ UNREADABLE: kept })
            });
    }
    if !call.input.is_object() {
        call.input = Value::Object(serde_json::Map::new());
    }
    call
}

/// What a part says, when it is text with something in it.
fn words(part: &Part) -> Option<&str> {
    match part {
        Part::Text { text } if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

/// Whether a text ends in a call that was written out and not made. Seen from GLM on a first turn.
/// One that is shown to a reader stands in a sentence or a fence and does not end the text.
fn ends_in_a_call(text: &str) -> bool {
    let Some(rest) = text.trim_end().strip_suffix('>') else {
        return false;
    };
    let Some((before, tag)) = rest.rsplit_once("</") else {
        return false;
    };
    let name = tag.rsplit_once(':').map_or(tag, |(_, name)| name);
    CALL_TAGS.contains(&name) && before.contains(&format!("<{tag}"))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use serde_json::json;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;
    use crate::model::testkit::{Answer, http_server};

    fn stream(events: &[Value]) -> String {
        let mut out = String::new();
        for e in events {
            let _ = write!(
                out,
                "event: {}\ndata: {e}\n\n",
                e["type"].as_str().unwrap_or_default()
            );
        }
        out
    }

    fn whole() -> Vec<Value> {
        vec![
            json!({"type":"message_start","message":{"id":"m","model":"m-1","usage":{"input_tokens":5,"cache_read_input_tokens":90}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm é"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"zai:s"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"on"}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" it"}}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"c","name":"look","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"ops\":"}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"[1]}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
            json!({"type":"message_stop"}),
        ]
    }

    fn read(bytes: &[u8], cut: usize) -> Reply {
        let mut lines = Lines::default();
        let mut reader = Reader::default();
        let (a, b) = bytes.split_at(cut);
        for data in lines.take(a).into_iter().chain(lines.take(b)) {
            let event = serde_json::from_slice(&data).unwrap();
            match reader.take(&event) {
                Ok(Step::End(reply)) => return reply,
                Ok(_) => {}
                Err(Broken::Cut(why) | Broken::Away(why)) => panic!("cut at {cut}: {why}"),
                Err(Broken::Full(why)) => panic!("cut at {cut}: {why:?}"),
                Err(Broken::For(why)) => panic!("cut at {cut}: {why:?}"),
            }
        }
        panic!("no end, cut at {cut}")
    }

    #[test]
    fn a_reply_is_the_same_wherever_its_stream_is_cut() {
        let bytes = stream(&whole()).into_bytes();
        let want = Reply {
            parts: vec![
                Part::Thinking {
                    thinking: "hm é".into(),
                    signature: "zai:s".into(),
                },
                Part::Text {
                    text: "on it".into(),
                },
                Part::Call(Call {
                    id: "c".into(),
                    name: "look".into(),
                    input: json!({"ops":[1]}),
                }),
            ],
            stop: Stop::Calls,
            served: Served {
                model: "m-1".into(),
                used: Some(Used {
                    input: 5,
                    cached: 90,
                    output: 7,
                    ..Used::default()
                }),
                ..Served::default()
            },
            kept: None,
        };
        for cut in 0..bytes.len() {
            assert_eq!(read(&bytes, cut), want, "cut at {cut}");
        }
    }

    #[test]
    fn a_text_that_ends_in_a_call_is_no_answer_and_one_that_shows_a_call_is() {
        for (text, want) in [
            (
                "<invoke name=\"shell\">\n<parameter name=\"run\">ls</parameter>\n</invoke>\n",
                true,
            ),
            (
                "I look first.\n<tool_call>shell\n<arg_key>run</arg_key></tool_call>",
                true,
            ),
            (
                "<a:function_calls><a:invoke name=\"x\"></a:invoke></a:function_calls>",
                true,
            ),
            (
                "It is written so:\n```\n<invoke name=\"shell\"></invoke>\n```",
                false,
            ),
            ("The tag </invoke> closes it.", false),
            ("<svg><path/></svg>", false),
            ("no opening tag </invoke>", false),
            ("Done.", false),
        ] {
            assert_eq!(ends_in_a_call(text), want, "{text}");
        }
    }

    #[test]
    fn only_reasoning_is_an_empty_reply_and_arguments_that_are_no_json_are_kept() {
        let events: Vec<Value> = whole()
            .into_iter()
            .filter(|e| e["index"].as_u64().unwrap_or(0) == 0)
            .collect();
        assert_eq!(read(stream(&events).as_bytes(), 0).stop, Stop::Empty);
        let call = Call {
            id: "c".into(),
            name: "x".into(),
            input: json!({}),
        };
        assert_eq!(
            with_arguments(call.clone(), "{\"a\":").input,
            json!({ UNREADABLE: "{\"a\":" })
        );
        assert_eq!(with_arguments(call, "").input, json!({}));
    }

    #[tokio::test]
    async fn arguments_that_run_off_into_blanks_are_stopped_and_kept_short() {
        let mut events = whole();
        let at = events.iter().position(|e| {
            e.pointer("/delta/type").and_then(Value::as_str) == Some("input_json_delta")
        });
        let at = at.unwrap();
        let mut one = events[at].clone();
        let begun = "{\"ops\":[{\"";
        one["delta"]["partial_json"] = json!(begun);
        let mut blanks = one.clone();
        blanks["delta"]["partial_json"] = json!("\t\n ".repeat(100));
        // It never ends: what comes after them would be an error of the stream.
        events.truncate(at);
        events.push(one);
        events.extend(std::iter::repeat_n(blanks, 20));
        let (base, seen) = http_server(move |_| Answer::status(200, &stream(&events)));
        let (live, cancel) = (Live::default(), Cancel::default());
        let reply = ask_of(base, &cancel, &live).await.unwrap();
        assert_eq!(reply.stop, Stop::Calls);
        assert_eq!(seen.lock().unwrap().len(), 1, "it is not asked again");
        let Some(Part::Call(call)) = reply.parts.last() else {
            panic!("{:?}", reply.parts)
        };
        assert_eq!(call.input, json!({ UNREADABLE: begun }));

        let long = with_arguments(call.clone(), &"é".repeat(KEPT)).input;
        assert!(long[UNREADABLE].as_str().unwrap().len() <= KEPT);
    }

    async fn ask_of(base: String, cancel: &Cancel, live: &Live) -> Result<Reply, NoReply> {
        Model::new(Models {
            base,
            ticket: "t".into(),
            socket: None,
            profile: None,
            agent: None,
        })
        .ask("{}".into(), &"r".into(), &"q".into(), live, cancel)
        .await
    }

    #[tokio::test]
    async fn a_stream_without_its_end_is_asked_again_and_says_so() {
        let count = std::sync::atomic::AtomicUsize::new(0);
        let (base, seen) = http_server(move |_| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let events = whole();
            let upto = if n == 0 {
                events.len() - 2
            } else {
                events.len()
            };
            Answer::status(200, &stream(&events[..upto]))
        });
        let live = Live::default();
        let mut deltas = live.follow();
        let reply = ask_of(base, &Cancel::default(), &live).await.unwrap();
        assert_eq!(reply.stop, Stop::Calls);
        assert_eq!(seen.lock().unwrap().len(), 2);
        let mut again = 0;
        while let Ok(delta) = deltas.try_recv() {
            again += usize::from(matches!(delta.of, DeltaOf::Again(_)));
        }
        assert_eq!(again, 1);
    }

    #[tokio::test]
    async fn a_daemon_that_is_away_is_waited_for_and_said_once() {
        // A port that nobody listens on, until the daemon is back on it.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = port.local_addr().unwrap();
        drop(port);
        let live = Live::default();
        let mut deltas = live.follow();
        // On its own, so that whoever gives up is not waited for.
        tokio::spawn(async move {
            tokio::time::sleep(REDIAL * 4).await;
            let (server, _) = tokio::net::TcpListener::bind(at)
                .await
                .unwrap()
                .accept()
                .await
                .unwrap();
            let body = stream(&whole());
            let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length";
            let answer = format!("{head}: {}\r\n\r\n{body}", body.len());
            let mut server = server;
            let mut asked = [0; 4096];
            let _ = server.read(&mut asked).await.unwrap();
            server.write_all(answer.as_bytes()).await.unwrap();
        });
        let reply = ask_of(format!("http://{at}"), &Cancel::default(), &live).await;
        assert_eq!(reply.unwrap().stop, Stop::Calls);
        let mut again = 0;
        while let Ok(delta) = deltas.try_recv() {
            again += usize::from(matches!(delta.of, DeltaOf::Again(_)));
        }
        assert_eq!(again, 1);
    }

    #[tokio::test]
    async fn room_that_comes_back_soon_is_waited_for_and_later_room_is_not() {
        for (ms, asked) in [(300, 3), (SOON_MS * 2, 1)] {
            let count = std::sync::atomic::AtomicUsize::new(0);
            let (base, seen) = http_server(move |_| {
                if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 1 {
                    return Answer::status(200, &stream(&whole()));
                }
                let text = json!({"error":{"message":"nobody has room"}}).to_string();
                Answer::status(503, &text)
                    .with_header("x-cdeck-again", &(now_ms() + ms).to_string())
            });
            let live = Live::default();
            let mut deltas = live.follow();
            let reply = ask_of(base, &Cancel::default(), &live).await;
            assert_eq!(seen.lock().unwrap().len(), asked);
            if asked == 1 {
                let Err(NoReply::Failed(fault)) = reply else {
                    panic!("{reply:?}")
                };
                assert!(fault.again_ms.is_some(), "the turn is told when");
                continue;
            }
            assert_eq!(reply.unwrap().stop, Stop::Calls);
            let mut said = Vec::new();
            while let Ok(delta) = deltas.try_recv() {
                said.extend(match delta.of {
                    DeltaOf::Again(why) => Some(why),
                    _ => None,
                });
            }
            assert_eq!(said, ["nobody has room"], "it is said once");
        }
    }

    #[tokio::test]
    async fn stopping_ends_the_wait_for_a_daemon_that_is_away() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", port.local_addr().unwrap());
        drop(port);
        let (live, cancel) = (Live::default(), Cancel::default());
        let stop = async {
            tokio::time::sleep(REDIAL / 2).await;
            cancel.cancel();
        };
        let start = Instant::now();
        let (reply, ()) = tokio::join!(ask_of(base, &cancel, &live), stop);
        assert!(matches!(reply, Err(NoReply::Cancelled(_))));
        assert!(start.elapsed() < REDIAL * 3);
    }

    #[test]
    fn a_reply_that_was_billed_for_far_more_than_came_was_cut() {
        let mut events = whole();
        events.retain(|e| e["index"] != 0);
        let at = events.len() - 2;
        events[at]["usage"]["output_tokens"] = json!(5000);
        let mut reader = Reader {
            doubts: true,
            ..Reader::default()
        };
        let last = events.iter().map(|e| reader.take(e)).last().unwrap();
        assert!(matches!(last, Err(Broken::Cut(_))));
    }

    #[tokio::test]
    async fn a_refusal_is_told_in_the_servers_words_and_asked_once() {
        let (base, seen) = http_server(|_| {
            Answer::status(
                503,
                r#"{"type":"error","error":{"message":"work sits out for 5 min"}}"#,
            )
        });
        let live = Live::default();
        let error = ask_of(base, &Cancel::default(), &live).await.unwrap_err();
        assert_eq!(
            error,
            NoReply::Failed(Fault::new("work sits out for 5 min"))
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        let (base, _) = http_server(|_| {
            Answer::status(400, r#"{"error":{"message":"prompt is too long: 9 > 8"}}"#)
        });
        let error = ask_of(base, &Cancel::default(), &live).await.unwrap_err();
        assert_eq!(error, NoReply::TooLong);
        // Some providers say it after the stream has begun.
        let late = json!({"type":"error","error":{"message":"prompt is too long: openai [context_length_exceeded]"}});
        let (base, seen) =
            http_server(move |_| Answer::status(200, &stream(std::slice::from_ref(&late))));
        let error = ask_of(base, &Cancel::default(), &live).await.unwrap_err();
        assert_eq!(error, NoReply::TooLong);
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "asking again changes nothing"
        );
    }
}
