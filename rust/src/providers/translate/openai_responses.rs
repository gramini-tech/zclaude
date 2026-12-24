//! `OpenAI`'s Responses API against Anthropic Messages: for API keys, `ChatGPT` plan sign-ins
//! and every other provider that speaks Responses. A [`Backend`] says what a route takes.
//!
//! Request: the exchange is stateless (`store: false`), so every turn carries the whole
//! history as input items: messages, `function_call`, `function_call_output` and the model's
//! own reasoning. Tools are functions with `strict` off; `edit` can instead be a freeform tool
//! in the patch form those models are trained on. `prompt_cache_key` is [`cache_key`].
//!
//! Reasoning: a reply's reasoning item becomes a `thinking` block whose text is the summary and
//! whose signature is `<tag>:` and the item as it came (without its `status`). The next request
//! reads it back into the same item. Thinking that another provider signed is left out.
//! Anthropic's driver drops ours in turn, since [`crate::providers::origin`] sees the `:`.
//!
//! Reply: text streams as it comes, and a tool call is reported whole, when its item is done.
//! `response.completed` ends the message, `response.incomplete` is `max_tokens` or `refusal`,
//! and `response.failed`, `error` and an end without either are [`Unsupported`]. A `thinking`
//! block that another provider signed is dropped here too, since its reasoning cannot travel.
//!
//! Sources, read 24 Dec 2026: the `OpenAPI` document (`openai/openai-openapi`, `openapi.yaml`);
//! `openai/codex` at `1c48bf8` (`codex-api/src/{common,sse/responses}.rs`, `core/src/client.rs`);
//! `anomalyco/opencode` at `1df3dca` (`packages/ai/src/protocols/open-responses.ts`);
//! developers.openai.com `siwc/token-sharing-open-source/preview-limitations` (`ChatGPT` plans).

use std::collections::{HashMap, HashSet};

use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::gemini::thinking_level;
use super::openai_chat::error_message;
use super::{
    Blocks, Sse, Usage, arr, blob, frame, invalid_object, n, s, stable_id, system_text, tool_names,
};
use crate::providers::{StreamTranslator, Translator, Unsupported};

/// The `apply_patch` grammar of `openai/codex`, `codex-rs/core/assets/tools/apply_patch.lark`
/// (Apache-2.0). Changed here: the `then` line, which carries `edit`'s check command.
const PATCH_GRAMMAR: &str = r#"start: begin_patch hunk+ then? end_patch
begin_patch: "*** Begin Patch" LF
end_patch: "*** End Patch" LF?

hunk: add_hunk | delete_hunk | update_hunk
add_hunk: "*** Add File: " filename LF add_line+
delete_hunk: "*** Delete File: " filename LF
update_hunk: "*** Update File: " filename LF change_move? change?

filename: /(.+)/
add_line: "+" /(.*)/ LF -> line

change_move: "*** Move to: " filename LF
change: (change_context | change_line)+ eof_line?
change_context: ("@@" | "@@ " /(.+)/) LF
change_line: ("+" | "-" | " ") /(.*)/ LF
eof_line: "*** End of File" LF

then: "*** Then: " /(.+)/ LF

%import common.LF
"#;

const PATCH_ABOUT: &str = "Change files with a patch. All changes of a call are made, or none. This is a FREEFORM tool, so do not wrap the patch in JSON. The lines you keep or remove must be in the file exactly once. A last line `*** Then: <command>` before `*** End Patch` runs a command after the changes, such as the check for what you changed.";

/// The tool that is offered in patch form.
const EDIT: &str = "edit";

/// The effort words, weakest first.
const RANKS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Output items that the model's reasoning has to be followed by.
const ANSWERS: [&str; 2] = ["function_call", "custom_tool_call"];

/// Whether a route takes `max_output_tokens`, `temperature` and `top_p`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knobs {
    Taken,
    /// The route refuses the request that has one, so they are not sent.
    Refused,
}

/// Where the tool definitions go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolsAt {
    /// The request's `tools`.
    Top,
    /// An `additional_tools` input item, which `ChatGPT` plan usage asks for.
    Input,
}

/// Where the system prompt goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAt {
    Instructions,
    /// A leading developer message, as Codex and `OpenCode` send it: `OpenCode` found that newer
    /// models never cache `instructions`.
    Developer,
}

/// What one route to a Responses endpoint takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backend {
    /// The prefix of the reasoning signatures: only blocks with it are replayed.
    pub tag: &'static str,
    pub knobs: Knobs,
    pub tools: ToolsAt,
    pub system: SystemAt,
    /// The effort words the models take, weakest first; empty for models that do not reason.
    pub efforts: &'static [&'static str],
    /// Offer `edit` as a freeform tool with the patch grammar.
    pub patch_edit: bool,
    /// Label earlier replies `commentary` or `final_answer`.
    pub phases: bool,
    /// Every request streams, whatever the client asked: see [`OpenAiResponses::gathered`].
    pub stream_only: bool,
}

impl Backend {
    /// An `OpenAI` API key.
    pub const API_KEY: Self = Self {
        tag: "openai",
        knobs: Knobs::Taken,
        tools: ToolsAt::Top,
        system: SystemAt::Developer,
        efforts: &["low", "medium", "high", "xhigh", "max"],
        patch_edit: true,
        phases: true,
        stream_only: false,
    };

    /// A `ChatGPT` plan sign-in (`Sign in with ChatGPT`, on the public endpoint).
    pub const CHATGPT: Self = Self {
        knobs: Knobs::Refused,
        tools: ToolsAt::Input,
        stream_only: true,
        ..Self::API_KEY
    };

    /// Another provider's Responses endpoint: the plain protocol.
    pub const COMPATIBLE: Self = Self {
        system: SystemAt::Instructions,
        efforts: &["low", "medium", "high"],
        patch_edit: false,
        phases: false,
        ..Self::API_KEY
    };
}

/// The cache key of a session: a hash, so that an account's name never leaves as one. The
/// driver sends the same value in the `session-id` header, which `ChatGPT` routes its cache by.
#[must_use]
pub fn cache_key(session: &str) -> String {
    stable_id("cdeck-", session, &[])
}

/// The Responses translator. It keeps no state: all it needs comes back in the history.
#[derive(Debug, Clone, Copy)]
pub struct OpenAiResponses {
    pub backend: Backend,
}

impl OpenAiResponses {
    #[must_use]
    pub const fn new(backend: Backend) -> Self {
        Self { backend }
    }

    /// A whole stream as one Anthropic message.
    fn whole(&self, stream: &[u8]) -> Result<Value, Unsupported> {
        let mut sse = Sse::new();
        let mut events = sse.push(stream);
        events.extend(sse.flush());
        let mut items = Vec::new();
        for event in events
            .iter()
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        {
            match s(&event, "type") {
                Some("response.output_item.done") => {
                    items.extend(event.get("item").cloned());
                }
                Some("response.completed" | "response.incomplete") => {
                    let mut response = event.get("response").cloned().unwrap_or_default();
                    // Some backends leave the finished response's output empty.
                    if arr(&response, "output").is_none_or(<[Value]>::is_empty)
                        && let Some(object) = response.as_object_mut()
                    {
                        object.insert("output".to_owned(), Value::Array(items));
                    }
                    return message_of(&response, self.backend.tag);
                }
                Some("response.failed" | "error") => return Err(failure(&event)),
                _ => {}
            }
        }
        Err(cut_short())
    }
}

impl Translator for OpenAiResponses {
    fn request(&self, body: &Value, model: &str, session: &str) -> Result<Value, Unsupported> {
        request(body, model, session, &self.backend)
    }

    fn response(&self, body: &Value, _session: &str) -> Result<Value, Unsupported> {
        message_of(body, self.backend.tag)
    }

    fn gathered(&self, stream: &[u8]) -> Option<Result<Value, Unsupported>> {
        Some(self.whole(stream))
    }

    fn stream(&self, _session: &str) -> Box<dyn StreamTranslator> {
        Box::new(ResponsesStream::new(self.backend.tag))
    }

    fn error(&self, status: u16, body: &[u8]) -> Value {
        let (kind, mut message) = error_message(status, body);
        if too_long(&message) {
            message = format!("prompt is too long: {message}");
        }
        json!({"type": "error", "error": {"type": kind, "message": message}})
    }
}

fn refused(what: impl Into<String>) -> Unsupported {
    Unsupported(what.into())
}

// ---------------------------------------------------------------------------------------
// Request.

fn request(
    body: &Value,
    model: &str,
    session: &str,
    backend: &Backend,
) -> Result<Value, Unsupported> {
    refuse_what_has_no_form(body)?;
    let messages = arr(body, "messages").ok_or_else(|| refused("no messages"))?;
    let patch = has_patch_edit(body, backend);
    let tools = tool_definitions(body.get("tools"), patch)?;
    let system = system_text(body)?.filter(|t| !t.trim().is_empty());
    let mut input = Vec::new();
    let mut out = Map::new();
    out.insert("model".to_owned(), json!(model));
    if backend.tools == ToolsAt::Input && !tools.is_empty() {
        input.push(json!({"type": "additional_tools", "role": "developer", "tools": tools}));
    } else if !tools.is_empty() {
        out.insert("tools".to_owned(), Value::Array(tools));
    }
    match (system, backend.system) {
        (Some(text), SystemAt::Instructions) => {
            out.insert("instructions".to_owned(), json!(text));
        }
        (Some(text), SystemAt::Developer) => input.push(developer(&text)),
        (None, _) => {}
    }
    History::new(backend, patch).read(messages, &mut input)?;
    if input.is_empty() {
        return Err(refused("a request with no messages"));
    }
    out.insert("input".to_owned(), Value::Array(input));
    choice(body, backend, &mut out)?;
    reasoning(body, backend, &mut out);
    if let Some(format) = output_format(body)? {
        out.insert("text".to_owned(), json!({"format": format}));
    }
    if backend.knobs == Knobs::Taken {
        knobs(body, &mut out);
    }
    let stream = backend.stream_only || body.get("stream") == Some(&Value::Bool(true));
    out.insert("store".to_owned(), json!(false));
    out.insert("stream".to_owned(), json!(stream));
    out.insert("prompt_cache_key".to_owned(), json!(cache_key(session)));
    Ok(Value::Object(out))
}

/// Fields that change what comes back and that Responses has no place for.
fn refuse_what_has_no_form(body: &Value) -> Result<(), Unsupported> {
    for field in ["stop_sequences", "top_k", "mcp_servers", "container"] {
        let set = body
            .get(field)
            .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
        if set {
            return Err(refused(format!(
                "the Responses API has no {field}; send the request without it, or to an Anthropic account"
            )));
        }
    }
    Ok(())
}

fn developer(text: &str) -> Value {
    json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": text}]})
}

fn knobs(body: &Value, out: &mut Map<String, Value>) {
    if let Some(max) = n(body, "max_tokens") {
        // Below 16 the API refuses the request.
        out.insert("max_output_tokens".to_owned(), json!(max.max(16)));
    }
    for name in ["temperature", "top_p"] {
        // 1 is the default, and reasoning models refuse the field itself.
        if let Some(value) = body.get(name).filter(|v| !v.is_null())
            && value
                .as_f64()
                .is_none_or(|v| (v - 1.0).abs() > f64::EPSILON)
        {
            out.insert(name.to_owned(), value.clone());
        }
    }
}

/// `reasoning` and the ask for the encrypted items that carry it to the next turn.
fn reasoning(body: &Value, backend: &Backend, out: &mut Map<String, Value>) {
    if backend.efforts.is_empty() {
        return;
    }
    let thinking = body.get("thinking").unwrap_or(&Value::Null);
    let kind = s(thinking, "type");
    let wanted = body
        .get("output_config")
        .and_then(|c| s(c, "effort"))
        .or(match kind {
            Some("disabled") => Some("none"),
            Some("enabled") => n(thinking, "budget_tokens").map(thinking_level),
            _ => None,
        });
    let mut reasoning = Map::new();
    if let Some(effort) = wanted.and_then(|w| nearest_effort(w, backend.efforts)) {
        reasoning.insert("effort".to_owned(), json!(effort));
    }
    if matches!(kind, Some("enabled" | "adaptive")) && s(thinking, "display") != Some("omitted") {
        reasoning.insert("summary".to_owned(), json!("auto"));
    }
    if !reasoning.is_empty() {
        out.insert("reasoning".to_owned(), Value::Object(reasoning));
    }
    out.insert("include".to_owned(), json!(["reasoning.encrypted_content"]));
}

/// The strongest offered effort that is not above the wanted one, else the weakest offered.
fn nearest_effort(wanted: &str, offered: &[&'static str]) -> Option<&'static str> {
    let rank = |word: &str| RANKS.iter().position(|r| *r == word);
    let top = rank(wanted)?;
    offered
        .iter()
        .rev()
        .find(|e| rank(e).is_some_and(|r| r <= top))
        .or_else(|| offered.first())
        .copied()
}

/// Anthropic's structured output as `text.format`.
fn output_format(body: &Value) -> Result<Option<Value>, Unsupported> {
    let Some(format) = body
        .get("output_config")
        .and_then(|c| c.get("format"))
        .or_else(|| body.get("output_format"))
        .filter(|f| !f.is_null())
    else {
        return Ok(None);
    };
    match (s(format, "type"), format.get("schema")) {
        (Some("json_schema"), Some(schema)) => Ok(Some(
            json!({"type": "json_schema", "name": "reply", "strict": false, "schema": schema}),
        )),
        (kind, _) => Err(refused(format!(
            "an output format of type {kind:?} has no translation"
        ))),
    }
}

/// Whether this request's `edit` is ours, with its list of changes, on a route that takes it
/// as a patch.
fn has_patch_edit(body: &Value, backend: &Backend) -> bool {
    backend.patch_edit
        && arr(body, "tools").unwrap_or_default().iter().any(|tool| {
            s(tool, "name") == Some(EDIT)
                && tool
                    .pointer("/input_schema/properties/changes/type")
                    .and_then(Value::as_str)
                    == Some("array")
        })
}

fn tool_definitions(defs: Option<&Value>, patch: bool) -> Result<Vec<Value>, Unsupported> {
    let defs = match defs {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(defs)) => defs,
        Some(_) => return Err(refused("tools is not an array")),
    };
    let mut out = Vec::new();
    for def in defs {
        let name = s(def, "name").ok_or_else(|| refused("a tool with no name"))?;
        if patch && name == EDIT {
            out.push(json!({
                "type": "custom", "name": EDIT, "description": PATCH_ABOUT,
                "format": {"type": "grammar", "syntax": "lark", "definition": PATCH_GRAMMAR},
            }));
            continue;
        }
        let Some(schema) = def.get("input_schema").filter(|v| v.is_object()) else {
            let kind = s(def, "type").unwrap_or("custom");
            return Err(refused(format!(
                "tool {name} of type {kind} has no input schema; only functions can be offered"
            )));
        };
        out.push(json!({
            "type": "function",
            "name": name,
            "description": s(def, "description").unwrap_or_default(),
            "parameters": schema,
            "strict": false,
        }));
    }
    Ok(out)
}

fn choice(
    body: &Value,
    backend: &Backend,
    out: &mut Map<String, Value>,
) -> Result<(), Unsupported> {
    let Some(choice) = body.get("tool_choice").filter(|c| !c.is_null()) else {
        return Ok(());
    };
    let value = match s(choice, "type") {
        Some("auto") => json!("auto"),
        Some("none") => json!("none"),
        Some("any") => json!("required"),
        Some("tool") => {
            let name = s(choice, "name").unwrap_or_default();
            let patch = name == EDIT && has_patch_edit(body, backend);
            json!({"type": if patch { "custom" } else { "function" }, "name": name})
        }
        other => {
            return Err(refused(format!("tool_choice {other:?} has no translation")));
        }
    };
    out.insert("tool_choice".to_owned(), value);
    if choice.get("disable_parallel_tool_use") == Some(&Value::Bool(true)) {
        out.insert("parallel_tool_calls".to_owned(), json!(false));
    }
    Ok(())
}

/// A call id the API takes: at most 64 characters.
fn call_id(id: &str) -> String {
    if id.len() > 64 {
        stable_id("call_", "", &[id])
    } else {
        id.to_owned()
    }
}

/// The messages as input items.
struct History<'a> {
    backend: &'a Backend,
    patch: bool,
    /// The calls that went out as freeform calls: their results have their own item type.
    freeform: HashSet<&'a str>,
}

impl<'a> History<'a> {
    fn new(backend: &'a Backend, patch: bool) -> Self {
        Self {
            backend,
            patch,
            freeform: HashSet::new(),
        }
    }

    fn read(mut self, messages: &'a [Value], input: &mut Vec<Value>) -> Result<(), Unsupported> {
        let names = tool_names(messages);
        for message in messages {
            let text;
            let blocks = match message.get("content") {
                Some(Value::Array(blocks)) => blocks.as_slice(),
                Some(Value::String(said)) => {
                    text = [json!({"type": "text", "text": said})];
                    // Borrowed blocks must outlive the loop only for ids, which text has none of.
                    self.plain(input, s(message, "role"), &text)?;
                    continue;
                }
                None => &[],
                Some(_) => return Err(refused("message content is neither text nor blocks")),
            };
            match s(message, "role") {
                Some("user") => self.user(input, blocks, &names)?,
                Some("assistant") => self.assistant(input, blocks)?,
                Some("system") => {
                    input.push(developer(&super::text_content(&json!(blocks))));
                }
                other => return Err(refused(format!("message role {other:?} has no item"))),
            }
        }
        drop_unanswered_reasoning(input);
        Ok(())
    }

    /// A message whose content is a plain string.
    fn plain(
        &self,
        input: &mut Vec<Value>,
        role: Option<&str>,
        blocks: &[Value],
    ) -> Result<(), Unsupported> {
        let said = super::text_content(&json!(blocks));
        if said.is_empty() {
            return Ok(());
        }
        match role {
            Some("user") => input.push(message("user", &[input_text(&said)])),
            Some("assistant") => {
                let mut item = message("assistant", &[output_text(&said)]);
                self.label(&mut item, false);
                input.push(item);
            }
            Some("system") => input.push(developer(&said)),
            other => return Err(refused(format!("message role {other:?} has no item"))),
        }
        Ok(())
    }

    fn label(&self, item: &mut Value, calls_follow: bool) {
        if self.backend.phases
            && let Some(object) = item.as_object_mut()
        {
            let phase = if calls_follow {
                "commentary"
            } else {
                "final_answer"
            };
            object.insert("phase".to_owned(), json!(phase));
        }
    }

    /// Text and images make a message; each result is an item of its own, in its place.
    fn user(
        &self,
        input: &mut Vec<Value>,
        blocks: &[Value],
        names: &HashMap<&str, &str>,
    ) -> Result<(), Unsupported> {
        let mut content = Vec::new();
        for block in blocks {
            if s(block, "type") == Some("tool_result") {
                flush(input, "user", &mut content);
                let id = s(block, "tool_use_id").unwrap_or_default();
                if !names.contains_key(id) {
                    return Err(refused(format!(
                        "tool_result for {id} whose tool_use is not in the messages"
                    )));
                }
                let kind = if self.freeform.contains(id) {
                    "custom_tool_call_output"
                } else {
                    "function_call_output"
                };
                input.push(json!({"type": kind, "call_id": call_id(id), "output": output(block)?}));
            } else {
                content.extend(part(block)?);
            }
        }
        flush(input, "user", &mut content);
        Ok(())
    }

    fn assistant(
        &mut self,
        input: &mut Vec<Value>,
        blocks: &'a [Value],
    ) -> Result<(), Unsupported> {
        let mut content = Vec::new();
        let mut said = Vec::new();
        let mut calls_follow = false;
        for block in blocks {
            let item = match s(block, "type") {
                Some("text") => {
                    if let Some(text) = s(block, "text").filter(|t| !t.is_empty()) {
                        content.push(output_text(text));
                    }
                    continue;
                }
                Some("thinking") => match own_reasoning(block, self.backend.tag) {
                    Some(item) => item,
                    None => continue,
                },
                Some("redacted_thinking") => continue,
                Some("tool_use") => {
                    calls_follow = true;
                    self.call(block)?
                }
                other => {
                    return Err(refused(format!(
                        "a {other:?} block in an assistant message has no item"
                    )));
                }
            };
            if !content.is_empty() {
                said.push(input.len());
                flush(input, "assistant", &mut content);
            }
            input.push(item);
        }
        let tail = (!content.is_empty()).then_some(input.len());
        flush(input, "assistant", &mut content);
        for at in said {
            if let Some(item) = input.get_mut(at) {
                self.label(item, calls_follow);
            }
        }
        if let Some(item) = tail.and_then(|at| input.get_mut(at)) {
            self.label(item, false);
        }
        Ok(())
    }

    /// An earlier call. An `edit` that the model wrote as a patch goes back as the same patch,
    /// byte for byte; any other call, one that another model made included, as a function call.
    fn call(&mut self, block: &'a Value) -> Result<Value, Unsupported> {
        let name = s(block, "name").ok_or_else(|| refused("a tool_use with no name"))?;
        let id = s(block, "id").unwrap_or_default();
        let arguments = match block.get("input") {
            None | Some(Value::Null) => json!({}),
            Some(input @ Value::Object(_)) => input.clone(),
            Some(_) => return Err(refused(format!("tool_use {name} input is not an object"))),
        };
        if self.patch
            && name == EDIT
            && let Some(patch) = s(&arguments, "patch")
            && patch_input(patch) == arguments
        {
            self.freeform.insert(id);
            return Ok(
                json!({"type": "custom_tool_call", "call_id": call_id(id), "name": name, "input": patch}),
            );
        }
        Ok(
            json!({"type": "function_call", "call_id": call_id(id), "name": name, "arguments": arguments.to_string()}),
        )
    }
}

fn input_text(text: &str) -> Value {
    json!({"type": "input_text", "text": text})
}

fn output_text(text: &str) -> Value {
    json!({"type": "output_text", "text": text})
}

fn message(role: &str, content: &[Value]) -> Value {
    json!({"type": "message", "role": role, "content": content})
}

fn flush(input: &mut Vec<Value>, role: &str, content: &mut Vec<Value>) {
    if !content.is_empty() {
        input.push(message(role, &std::mem::take(content)));
    }
}

/// A text, image or document block as a content part; `None` for empty text.
fn part(block: &Value) -> Result<Option<Value>, Unsupported> {
    let unreadable = |what: &str| refused(format!("{what} has a source that cannot be sent"));
    let url = |media_type: &str, data: &str| {
        if data.starts_with("http://") || data.starts_with("https://") {
            data.to_owned()
        } else {
            format!("data:{media_type};base64,{data}")
        }
    };
    match s(block, "type") {
        Some("text") => Ok(s(block, "text").filter(|t| !t.is_empty()).map(input_text)),
        Some("image") => {
            let (media_type, data) = blob(block).ok_or_else(|| unreadable("an image"))?;
            Ok(Some(
                json!({"type": "input_image", "detail": "auto", "image_url": url(&media_type, &data)}),
            ))
        }
        Some("document") => {
            let source = block.get("source").unwrap_or(&Value::Null);
            if s(source, "type") == Some("text") {
                return Ok(s(source, "data").map(input_text));
            }
            let (media_type, data) = blob(block).ok_or_else(|| unreadable("a document"))?;
            let name = s(block, "title").unwrap_or("document.pdf");
            Ok(Some(if s(source, "type") == Some("url") {
                json!({"type": "input_file", "file_url": data})
            } else {
                json!({"type": "input_file", "filename": name, "file_data": url(&media_type, &data)})
            }))
        }
        other => Err(refused(format!("a {other:?} block has no content part"))),
    }
}

/// A result's `output`: its text, or content parts once it holds more than text. There is no
/// error flag in Responses, so a failed result says so in words.
fn output(result: &Value) -> Result<Value, Unsupported> {
    let failed = result.get("is_error") == Some(&Value::Bool(true));
    let mark = |text: String| {
        if failed {
            format!("[the tool failed] {text}")
        } else {
            text
        }
    };
    let content = result.get("content").unwrap_or(&Value::Null);
    let Some(blocks) = content.as_array() else {
        return Ok(json!(mark(super::text_content(content))));
    };
    if blocks.iter().all(|b| s(b, "type") == Some("text")) {
        return Ok(json!(mark(super::text_content(content))));
    }
    let mut parts = Vec::new();
    if failed {
        parts.push(input_text("[the tool failed]"));
    }
    for block in blocks {
        parts.extend(part(block)?);
    }
    Ok(Value::Array(parts))
}

/// The reasoning item a `thinking` block of ours carries; `None` for another's, and for one
/// that holds nothing a stateless request can use.
fn own_reasoning(block: &Value, tag: &str) -> Option<Value> {
    let packed = s(block, "signature")?
        .strip_prefix(tag)?
        .strip_prefix(':')?;
    let Some(item) = serde_json::from_str::<Value>(packed)
        .ok()
        .filter(|item| s(item, "type") == Some("reasoning"))
    else {
        tracing::warn!("a reasoning signature of ours cannot be read; the block is left out");
        return None;
    };
    let usable = s(&item, "encrypted_content").is_some_and(|c| !c.is_empty())
        || arr(&item, "content").is_some_and(|c| !c.is_empty());
    usable.then_some(item)
}

/// The API refuses reasoning that no message or call follows, which a cut reply leaves behind.
fn drop_unanswered_reasoning(input: &mut Vec<Value>) {
    let mut answered = false;
    let mut keep: Vec<bool> = input
        .iter()
        .rev()
        .map(|item| {
            let kind = s(item, "type").unwrap_or_default();
            if kind == "reasoning" {
                return answered;
            }
            answered = ANSWERS.contains(&kind) || s(item, "role") == Some("assistant");
            true
        })
        .collect();
    input.retain(|_| keep.pop().unwrap_or(true));
}

// ---------------------------------------------------------------------------------------
// The patch form of `edit`.

/// The input of an `edit` call for a patch. The patch stays in it, so that the history can give
/// the model its own bytes back. A patch that cannot be read makes `changes` the reason, which
/// `edit` refuses with that text in its answer.
fn patch_input(patch: &str) -> Value {
    match Patch::read(patch) {
        Ok((changes, then)) => {
            let mut input = Map::new();
            input.insert("changes".to_owned(), Value::Array(changes));
            if let Some(then) = then {
                input.insert("then".to_owned(), Value::String(then));
            }
            input.insert("patch".to_owned(), json!(patch));
            Value::Object(input)
        }
        Err(why) => {
            json!({"changes": format!("The patch cannot be applied: {why}"), "patch": patch})
        }
    }
}

/// One `@@` part of an update: the lines that are there and the lines that shall be.
#[derive(Debug, Default)]
struct Chunk {
    header: Option<String>,
    old: String,
    new: String,
}

#[derive(Debug)]
enum Hunk {
    /// Between two files.
    Closed,
    Add {
        path: String,
        content: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        parts: Vec<Chunk>,
    },
}

/// A patch being read into `edit`'s changes.
struct Patch {
    changes: Vec<Value>,
    open: Hunk,
    then: Option<String>,
}

impl Patch {
    fn read(text: &str) -> Result<(Vec<Value>, Option<String>), String> {
        let mut lines: Vec<&str> = text.trim().lines().collect();
        let ends = (lines.pop(), lines.first().copied());
        if ends.0.map(str::trim) != Some("*** End Patch")
            || ends.1.map(str::trim) != Some("*** Begin Patch")
        {
            return Err("it must start with `*** Begin Patch` and end with `*** End Patch`".into());
        }
        let mut patch = Self {
            changes: Vec::new(),
            open: Hunk::Closed,
            then: None,
        };
        for line in lines.into_iter().skip(1) {
            patch.line(line)?;
        }
        patch.close()?;
        if patch.changes.is_empty() {
            return Err("it changes no file".into());
        }
        Ok((patch.changes, patch.then))
    }

    fn line(&mut self, line: &str) -> Result<(), String> {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            self.close()?;
            self.open = Hunk::Add {
                path: path.trim().to_owned(),
                content: String::new(),
            };
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            self.close()?;
            self.changes
                .push(json!({"path": path.trim(), "delete": true}));
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            self.close()?;
            self.open = Hunk::Update {
                path: path.trim().to_owned(),
                move_to: None,
                parts: Vec::new(),
            };
        } else if let Some(command) = line.strip_prefix("*** Then: ") {
            self.then = Some(command.trim().to_owned());
        } else if line.trim() != "*** End of File" {
            return self.body(line);
        }
        Ok(())
    }

    /// A line inside a file's part.
    fn body(&mut self, line: &str) -> Result<(), String> {
        let odd = || format!("the line `{line}` is not part of a patch");
        match &mut self.open {
            Hunk::Closed => return Err(odd()),
            Hunk::Add { content, .. } => {
                content.push_str(line.strip_prefix('+').ok_or_else(odd)?);
                content.push('\n');
            }
            Hunk::Update { move_to, parts, .. } => {
                if let Some(target) = line.strip_prefix("*** Move to: ") {
                    *move_to = Some(target.trim().to_owned());
                    return Ok(());
                }
                if let Some(header) = line.strip_prefix("@@") {
                    let header = header.strip_prefix(' ').unwrap_or(header);
                    parts.push(Chunk {
                        header: (!header.is_empty()).then(|| header.to_owned()),
                        ..Chunk::default()
                    });
                    return Ok(());
                }
                if parts.is_empty() {
                    parts.push(Chunk::default());
                }
                let Some(chunk) = parts.last_mut() else {
                    return Err(odd());
                };
                let mut rest = line.chars();
                let (old, new) = match rest.next() {
                    // An empty line is an empty line of context.
                    None | Some(' ') => (true, true),
                    Some('-') => (true, false),
                    Some('+') => (false, true),
                    Some(_) => return Err(odd()),
                };
                for (wanted, side) in [(old, &mut chunk.old), (new, &mut chunk.new)] {
                    if wanted {
                        side.push_str(rest.as_str());
                        side.push('\n');
                    }
                }
            }
        }
        Ok(())
    }

    /// The open file's changes.
    fn close(&mut self) -> Result<(), String> {
        match std::mem::replace(&mut self.open, Hunk::Closed) {
            Hunk::Closed => {}
            Hunk::Add { path, content } => {
                self.changes.push(json!({"path": path, "create": content}));
            }
            Hunk::Update {
                path,
                move_to,
                parts,
            } => {
                let before = self.changes.len();
                for mut chunk in parts {
                    if chunk.old == chunk.new {
                        continue;
                    }
                    if chunk.old.is_empty() {
                        // Lines added with no context go after the `@@` line.
                        let Some(header) = chunk.header else {
                            return Err(format!(
                                "{path}: lines are only added, with no line that says where; keep a line before or after them"
                            ));
                        };
                        chunk.old = format!("{header}\n");
                        chunk.new.insert_str(0, &chunk.old);
                    }
                    self.changes
                        .push(json!({"path": path, "old": chunk.old, "new": chunk.new}));
                }
                if let Some(target) = move_to {
                    self.changes.push(json!({"path": path, "move_to": target}));
                }
                if self.changes.len() == before {
                    return Err(format!("{path}: the update changes nothing"));
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// Reply.

/// An output item as an Anthropic content block; `None` for an item the client has no use for
/// and for a call that was cut short.
fn content_block(item: &Value, tag: &str) -> Result<Option<Value>, Unsupported> {
    let texts = |key: &str, between: &str| {
        arr(item, key)
            .unwrap_or_default()
            .iter()
            .filter_map(|p| s(p, "text").or_else(|| s(p, "refusal")))
            .collect::<Vec<_>>()
            .join(between)
    };
    match s(item, "type") {
        Some("reasoning") => {
            let mut kept = item.clone();
            if let Some(object) = kept.as_object_mut() {
                object.shift_remove("status");
            }
            let mut thinking = texts("summary", "\n\n");
            if thinking.is_empty() {
                thinking = texts("content", "\n\n");
            }
            let holds = s(item, "encrypted_content").is_some_and(|c| !c.is_empty());
            Ok((holds || !thinking.is_empty()).then(|| {
                json!({"type": "thinking", "thinking": thinking, "signature": format!("{tag}:{kept}")})
            }))
        }
        Some("message") => {
            let text = texts("content", "");
            Ok((!text.is_empty()).then(|| json!({"type": "text", "text": text})))
        }
        Some("function_call" | "custom_tool_call") => {
            if s(item, "status") == Some("incomplete") {
                return Ok(None);
            }
            let name = s(item, "name")
                .filter(|n| !n.is_empty())
                .ok_or_else(|| refused("a tool call arrived without a name"))?;
            let id = s(item, "call_id")
                .filter(|i| !i.is_empty())
                .ok_or_else(|| refused(format!("the call of {name} arrived without a call_id")))?;
            Ok(Some(
                json!({"type": "tool_use", "id": id, "name": name, "input": call_input(item, name)?}),
            ))
        }
        _ => Ok(None),
    }
}

fn call_input(item: &Value, name: &str) -> Result<Value, Unsupported> {
    if s(item, "type") == Some("custom_tool_call") {
        let written = s(item, "input").unwrap_or_default();
        return Ok(if name == EDIT {
            patch_input(written)
        } else {
            json!({"input": written})
        });
    }
    let text = s(item, "arguments")
        .filter(|a| !a.trim().is_empty())
        .unwrap_or("{}");
    if let Some(why) = invalid_object(text) {
        return Err(refused(format!("{name}: {why}")));
    }
    serde_json::from_str(text).map_err(|e| refused(format!("{name}: {e}")))
}

fn refuses(item: &Value) -> bool {
    arr(item, "content")
        .unwrap_or_default()
        .iter()
        .any(|p| s(p, "type") == Some("refusal"))
}

/// The counts, cached and written tokens taken out of the input.
fn usage_of(response: &Value) -> Usage {
    let Some(usage) = response.get("usage").filter(|u| u.is_object()) else {
        return Usage::default();
    };
    let detail = |key: &str| {
        usage
            .get("input_tokens_details")
            .and_then(|d| n(d, key))
            .unwrap_or(0)
    };
    let (read, written) = (detail("cached_tokens"), detail("cache_write_tokens"));
    Usage {
        input_tokens: n(usage, "input_tokens")
            .unwrap_or(0)
            .saturating_sub(read.saturating_add(written)),
        cache_read_input_tokens: read,
        cache_creation_input_tokens: written,
        output_tokens: n(usage, "output_tokens").unwrap_or(0),
    }
}

/// The reason of a response that stopped short, when it did.
fn incomplete_reason(response: &Value) -> Option<&str> {
    let reason = response
        .get("incomplete_details")
        .and_then(|d| s(d, "reason"));
    reason.or_else(|| (s(response, "status") == Some("incomplete")).then_some("unknown"))
}

fn stop_reason(
    response: &Value,
    has_call: bool,
    refusal: bool,
) -> Result<&'static str, Unsupported> {
    Ok(match incomplete_reason(response) {
        Some("max_output_tokens") => "max_tokens",
        Some("content_filter") => "refusal",
        Some(other) => {
            return Err(refused(format!(
                "openai left the reply incomplete: {other}"
            )));
        }
        None if refusal => "refusal",
        None if has_call => "tool_use",
        None => "end_turn",
    })
}

fn too_long(message: &str) -> bool {
    let lower = message.to_lowercase();
    ["context_length_exceeded", "exceeds the context window"]
        .iter()
        .any(|says| lower.contains(says))
}

/// What a `response.failed` or `error` event says, its code kept, in the words the clients
/// know when the conversation is too long.
fn failure(event: &Value) -> Unsupported {
    let error = event
        .pointer("/response/error")
        .or_else(|| event.get("error"))
        .filter(|e| !e.is_null())
        .unwrap_or(event);
    let code = s(error, "code")
        .or_else(|| s(error, "type").filter(|t| *t != "error"))
        .unwrap_or("unknown");
    let text = s(error, "message").map_or_else(|| event.to_string(), ToOwned::to_owned);
    let message = format!("openai [{code}]: {text}");
    refused(if too_long(&message) {
        format!("prompt is too long: {message}")
    } else {
        message
    })
}

fn cut_short() -> Unsupported {
    refused("the openai stream ended before the response was finished")
}

/// A whole response object as an Anthropic message.
fn message_of(response: &Value, tag: &str) -> Result<Value, Unsupported> {
    let failed = s(response, "status") == Some("failed")
        || response.get("error").is_some_and(|e| !e.is_null());
    if failed {
        return Err(failure(response));
    }
    let output =
        arr(response, "output").ok_or_else(|| refused("an openai reply with no output"))?;
    let mut content = Vec::new();
    for item in output {
        content.extend(content_block(item, tag)?);
    }
    let has_call = content.iter().any(|b| s(b, "type") == Some("tool_use"));
    let stop = stop_reason(response, has_call, output.iter().any(refuses))?;
    Ok(json!({
        "id": format!("msg_{}", s(response, "id").unwrap_or("openai")),
        "type": "message",
        "role": "assistant",
        "model": s(response, "model").unwrap_or("openai"),
        "content": content,
        "stop_reason": stop,
        "stop_sequence": Value::Null,
        "usage": usage_of(response).json(),
    }))
}

// ---------------------------------------------------------------------------------------
// Stream.

struct ResponsesStream {
    tag: &'static str,
    sse: Sse,
    blocks: Option<Blocks>,
    model: Option<String>,
    id: Option<String>,
    /// Items whose words came as deltas, and items that are reported, by index and by id.
    streamed: HashSet<String>,
    done: HashSet<String>,
    has_call: bool,
    refusal: bool,
    ended: bool,
    failure: Option<Unsupported>,
}

/// What names an item across its events: its place in the output, and its id.
fn keys(index: Option<u64>, id: Option<&str>) -> impl Iterator<Item = String> {
    index
        .map(|i| format!("#{i}"))
        .into_iter()
        .chain(id.map(ToOwned::to_owned))
}

impl ResponsesStream {
    fn new(tag: &'static str) -> Self {
        Self {
            tag,
            sse: Sse::new(),
            blocks: None,
            model: None,
            id: None,
            streamed: HashSet::new(),
            done: HashSet::new(),
            has_call: false,
            refusal: false,
            ended: false,
            failure: None,
        }
    }

    fn blocks(&mut self) -> &mut Blocks {
        self.blocks.get_or_insert_with(|| {
            Blocks::new(
                self.model.as_deref().unwrap_or("openai"),
                format!("msg_{}", self.id.as_deref().unwrap_or("openai")),
            )
        })
    }

    /// The stream failed: nothing more is read, and `finish` reports it.
    fn fail(&mut self, why: Unsupported) {
        self.ended = true;
        self.failure = Some(why);
    }

    /// The server's own sign of life, passed on once the message has started: before that it
    /// would only take away the chance to try another account.
    fn ping(&self) -> Vec<Bytes> {
        if self.blocks.as_ref().is_some_and(Blocks::started) {
            vec![frame("ping", &json!({"type": "ping"}))]
        } else {
            Vec::new()
        }
    }

    fn data(&mut self, data: &str) -> Vec<Bytes> {
        if self.ended || data.trim() == "[DONE]" {
            return Vec::new();
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            self.fail(refused("openai sent an event that is not JSON"));
            return Vec::new();
        };
        let kind = s(&event, "type").unwrap_or_default();
        // `error` arrives under its own type, bare, or nested in an object with no type.
        if matches!(kind, "response.failed" | "error")
            || (kind.is_empty() && event.get("error").is_some_and(|e| !e.is_null()))
        {
            self.fail(failure(&event));
            return Vec::new();
        }
        match kind {
            "response.created" => {
                let response = event.get("response").unwrap_or(&Value::Null);
                self.model = s(response, "model").map(ToOwned::to_owned);
                self.id = s(response, "id").map(ToOwned::to_owned);
                Vec::new()
            }
            "response.output_text.delta" => self.words(&event, false),
            "response.refusal.delta" => {
                self.refusal = true;
                self.words(&event, false)
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.words(&event, true)
            }
            // A second part of a summary starts a paragraph.
            "response.reasoning_summary_part.added"
                if n(&event, "summary_index").is_some_and(|i| i > 0) =>
            {
                self.blocks().thinking("\n\n")
            }
            "response.output_item.done" => {
                let item = event.get("item").unwrap_or(&Value::Null);
                self.item(n(&event, "output_index"), item)
            }
            "response.completed" | "response.incomplete" | "response.done" => {
                self.complete(event.get("response").unwrap_or(&Value::Null))
            }
            "response.in_progress" | "keepalive" => self.ping(),
            _ => Vec::new(),
        }
    }

    /// A delta of text or of reasoning.
    fn words(&mut self, event: &Value, reasoning: bool) -> Vec<Bytes> {
        let Some(delta) = s(event, "delta").filter(|d| !d.is_empty()) else {
            return Vec::new();
        };
        self.streamed
            .extend(keys(n(event, "output_index"), s(event, "item_id")));
        if reasoning {
            self.blocks().thinking(delta)
        } else {
            self.blocks().text(delta)
        }
    }

    /// A finished item: what its deltas did not say is said now.
    fn item(&mut self, index: Option<u64>, item: &Value) -> Vec<Bytes> {
        let names: Vec<String> =
            keys(index, s(item, "id").or_else(|| s(item, "call_id"))).collect();
        if names.iter().any(|k| self.done.contains(k)) {
            return Vec::new();
        }
        let streamed = names.iter().any(|k| self.streamed.contains(k));
        self.done.extend(names);
        self.refusal |= refuses(item);
        let block = match content_block(item, self.tag) {
            Ok(Some(block)) => block,
            Ok(None) => return Vec::new(),
            Err(why) => {
                self.fail(why);
                return Vec::new();
            }
        };
        let field = |key: &str| s(&block, key).unwrap_or_default();
        match field("type") {
            "thinking" => {
                let said = if streamed { "" } else { field("thinking") };
                let mut out = self.blocks().thinking(said);
                out.extend(self.blocks().signature(field("signature")));
                out
            }
            "text" if !streamed => self.blocks().text(field("text")),
            "tool_use" => {
                self.has_call = true;
                let input = block.get("input").cloned().unwrap_or_default();
                self.blocks().tool_use(field("id"), field("name"), &input)
            }
            _ => Vec::new(),
        }
    }

    fn complete(&mut self, response: &Value) -> Vec<Bytes> {
        let mut out = Vec::new();
        // Some servers leave out an item's own `done` event, and a reply cut at its length
        // holds half a call.
        let cut = incomplete_reason(response).is_some();
        for (index, item) in (0..).zip(arr(response, "output").unwrap_or_default()) {
            let call = ANSWERS.contains(&s(item, "type").unwrap_or_default());
            if !cut || !call {
                out.extend(self.item(Some(index), item));
            }
        }
        if self.failure.is_some() {
            return out;
        }
        match stop_reason(response, self.has_call, self.refusal) {
            Ok(stop) => {
                out.extend(self.blocks().end(stop, usage_of(response)));
                self.ended = true;
            }
            Err(why) => self.fail(why),
        }
        out
    }
}

impl StreamTranslator for ResponsesStream {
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
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        if !self.ended {
            return Err(cut_short());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::translate::testkit;

    const API: OpenAiResponses = OpenAiResponses::new(Backend::API_KEY);
    const PLAN: OpenAiResponses = OpenAiResponses::new(Backend::CHATGPT);
    const PLAIN: OpenAiResponses = OpenAiResponses::new(Backend::COMPATIBLE);

    const PATCH: &str = "*** Begin Patch\n*** Update File: a.rs\n@@ fn a() {\n-    one();\n+    two();\n }\n*** Add File: b.txt\n+hello\n*** Delete File: c.txt\n*** Then: cargo check\n*** End Patch\n";

    fn sse(events: &[Value]) -> String {
        let frame = |e| format!("event: {}\ndata: {e}\n\n", s(e, "type").unwrap_or_default());
        events.iter().map(frame).collect::<Vec<_>>().concat()
    }

    fn reasoning_item() -> Value {
        json!({"type": "reasoning", "id": "rs_1", "status": "completed",
            "summary": [{"type": "summary_text", "text": "Look first."}, {"type": "summary_text", "text": "Then é."}],
            "encrypted_content": "gAAAA+/=="})
    }

    fn usage() -> Value {
        json!({"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 700, "cache_write_tokens": 100},
            "output_tokens": 50, "output_tokens_details": {"reasoning_tokens": 20}, "total_tokens": 1050})
    }

    /// Reasoning, text, and two calls whose arguments interleave.
    fn exchange() -> Vec<Value> {
        let call = |id: &str, args: &str| json!({"type": "function_call", "id": format!("fc_{id}"), "call_id": id, "name": "Read", "arguments": args, "status": "completed"});
        let part = |index: u64, delta: &str| json!({"type": "response.function_call_arguments.delta", "output_index": index, "item_id": "x", "delta": delta});
        vec![
            json!({"type": "response.created", "response": {"id": "resp_1", "model": "m-1"}}),
            json!({"type": "response.in_progress"}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "item_id": "rs_1", "summary_index": 0, "delta": "Look first."}),
            json!({"type": "response.reasoning_summary_part.added", "output_index": 0, "item_id": "rs_1", "summary_index": 1}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "item_id": "rs_1", "summary_index": 1, "delta": "Then é."}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning_item()}),
            json!({"type": "response.output_text.delta", "output_index": 1, "item_id": "msg_1", "delta": "Reading "}),
            json!({"type": "response.output_text.delta", "output_index": 1, "item_id": "msg_1", "delta": "both."}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Reading both."}]}}),
            part(2, "{\"file_"),
            part(3, "{\"file_path\":"),
            part(2, "path\":\"a\"}"),
            json!({"type": "keepalive"}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": call("call_a", "{\"file_path\":\"a\"}")}),
            json!({"type": "response.output_item.done", "output_index": 3, "item": call("call_b", "{\"file_path\":\"b\"}")}),
            json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed", "usage": usage(),
                "output": [reasoning_item(), {"type": "message", "id": "msg_1", "content": []}, call("call_a", "{\"file_path\":\"a\"}"), call("call_b", "{\"file_path\":\"b\"}")]}}),
        ]
    }

    fn streamed(wire: &str, cut: usize) -> (Vec<Bytes>, Option<String>) {
        let mut stream = API.stream("s");
        let (a, b) = wire.as_bytes().split_at(cut);
        let mut frames = stream.feed(a);
        frames.extend(stream.feed(b));
        match stream.finish() {
            Ok(tail) => {
                frames.extend(tail);
                (frames, None)
            }
            Err(e) => (frames, Some(e.0)),
        }
    }

    /// The content blocks and the `message_delta` a client would put together.
    fn assembled(frames: &[Bytes]) -> (Vec<Value>, Value) {
        let mut content: Vec<Value> = Vec::new();
        let mut arguments: Vec<String> = Vec::new();
        let mut end = Value::Null;
        for (name, data) in testkit::events(frames) {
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

    fn edit_tool() -> Value {
        json!({"name": "edit", "description": "d", "input_schema": {"type": "object", "properties": {"changes": {"type": "array"}}}})
    }

    #[test]
    fn a_stream_is_the_same_message_wherever_its_bytes_are_cut() {
        let wire = sse(&exchange());
        let (frames, failed) = streamed(&wire, 0);
        assert_eq!(failed, None);
        let (content, end) = assembled(&frames);
        let kinds: Vec<&str> = content
            .iter()
            .map(|b| b["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["thinking", "text", "tool_use", "tool_use"]);
        assert_eq!(content[0]["thinking"], "Look first.\n\nThen é.");
        assert_eq!(content[1]["text"], "Reading both.");
        assert_eq!(content[2]["input"], json!({"file_path": "a"}));
        assert_eq!(content[3]["id"], "call_b");
        assert_eq!(end["delta"]["stop_reason"], "tool_use");
        assert_eq!(
            end["usage"],
            json!({"input_tokens": 200, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 700, "output_tokens": 50})
        );
        assert!(testkit::text_of(&frames).contains("event: ping"));
        let whole = testkit::text_of(&frames);
        for cut in 0..=wire.len() {
            assert_eq!(
                testkit::text_of(&streamed(&wire, cut).0),
                whole,
                "cut {cut}"
            );
        }
    }

    #[test]
    fn reasoning_goes_back_byte_for_byte_before_the_calls_that_followed_it() {
        let (content, _) = assembled(&streamed(&sse(&exchange()), 0).0);
        let claude = json!({"type": "thinking", "thinking": "x", "signature": "A".repeat(90)});
        let mut blocks = vec![claude, json!({"type": "redacted_thinking", "data": "d"})];
        blocks.extend(content);
        let body = json!({"messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": blocks},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_a", "content": "A"},
                {"type": "tool_result", "tool_use_id": "call_b", "is_error": true, "content": [
                    {"type": "text", "text": "B"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBO"}}]}]}]});
        let out = API.request(&body, "m", "s").unwrap();
        let input = out["input"].as_array().unwrap();
        let kinds: Vec<&str> = input.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "message",
                "reasoning",
                "message",
                "function_call",
                "function_call",
                "function_call_output",
                "function_call_output"
            ]
        );
        let mut sent = reasoning_item();
        sent.as_object_mut().unwrap().shift_remove("status");
        assert_eq!(input[1].to_string(), sent.to_string());
        assert_eq!(input[2]["phase"], "commentary");
        assert_eq!(input[3]["arguments"], "{\"file_path\":\"a\"}");
        assert_eq!(input[5]["output"], "A");
        assert_eq!(
            input[6]["output"],
            json!([{"type": "input_text", "text": "[the tool failed]"}, {"type": "input_text", "text": "B"},
                {"type": "input_image", "detail": "auto", "image_url": "data:image/png;base64,iVBO"}])
        );
        // Another route's tag does not take it, and reasoning that nothing followed goes.
        let other = OpenAiResponses::new(Backend {
            tag: "other",
            ..Backend::API_KEY
        });
        let out = other.request(&body, "m", "s").unwrap();
        assert!(!out["input"].to_string().contains("encrypted_content"));
        let alone = json!({"messages": [{"role": "user", "content": "go"},
            {"role": "assistant", "content": [blocks[2].clone()]},
            {"role": "user", "content": "on"}]});
        let out = API.request(&alone, "m", "s").unwrap();
        assert_eq!(out["input"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_key_takes_the_knobs_and_the_effort() {
        let body = json!({"max_tokens": 8000, "temperature": 0.2, "top_p": 1, "stream": true,
            "system": [{"type": "text", "text": "x-anthropic-billing-header: v"}, {"type": "text", "text": "Be brief."}],
            "thinking": {"type": "enabled", "budget_tokens": 10000},
            "tools": [{"name": "Read", "description": "r", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "tool", "name": "Read", "disable_parallel_tool_use": true},
            "messages": [{"role": "user", "content": "hi"}]});
        let out = API.request(&body, "m-9", "sess").unwrap();
        assert_eq!(out["model"], "m-9");
        assert_eq!(out["max_output_tokens"], 8000);
        assert_eq!(out["temperature"], 0.2);
        assert!(out.get("top_p").is_none(), "the default is not sent");
        assert_eq!(out["store"], false);
        assert_eq!(out["stream"], true);
        assert_eq!(out["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(
            out["reasoning"],
            json!({"effort": "medium", "summary": "auto"})
        );
        assert_eq!(out["prompt_cache_key"], cache_key("sess"));
        assert_ne!(cache_key("sess"), cache_key("other"));
        assert!(cache_key(&"long".repeat(100)).len() <= 64);
        assert_eq!(out["tools"][0]["strict"], false);
        assert_eq!(
            out["tool_choice"],
            json!({"type": "function", "name": "Read"})
        );
        assert_eq!(out["parallel_tool_calls"], false);
        assert_eq!(out["input"][0]["role"], "developer");
        assert_eq!(out["input"][0]["content"][0]["text"], "Be brief.");
        let plain = PLAIN.request(&body, "m", "s").unwrap();
        assert_eq!(plain["instructions"], "Be brief.");
        assert_eq!(plain["input"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_chatgpt_plan_gets_only_what_it_takes() {
        let body = json!({"max_tokens": 8000, "temperature": 0.2, "top_p": 0.5, "metadata": {"user_id": "u"},
            "system": "s", "tools": [{"name": "Read", "input_schema": {"type": "object"}}],
            "messages": [{"role": "user", "content": "hi"}]});
        let out = PLAN.request(&body, "m", "s").unwrap();
        for gone in [
            "max_output_tokens",
            "temperature",
            "top_p",
            "tools",
            "instructions",
            "metadata",
        ] {
            assert!(out.get(gone).is_none(), "{gone} was sent");
        }
        assert_eq!(out["stream"], true, "the route only streams");
        assert_eq!(out["input"][0]["type"], "additional_tools");
        assert_eq!(out["input"][0]["tools"][0]["name"], "Read");
        assert_eq!(out["input"][1]["role"], "developer");
    }

    #[test]
    fn efforts_are_taken_down_to_what_the_route_offers() {
        let effort = |backend: Backend, extra: Value| {
            let mut body = json!({"messages": [{"role": "user", "content": "x"}]});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            OpenAiResponses::new(backend)
                .request(&body, "m", "s")
                .unwrap()["reasoning"]["effort"]
                .clone()
        };
        let max = json!({"output_config": {"effort": "max"}});
        assert_eq!(effort(Backend::API_KEY, max.clone()), "max");
        assert_eq!(effort(Backend::COMPATIBLE, max.clone()), "high");
        assert_eq!(
            effort(Backend::API_KEY, json!({"thinking": {"type": "disabled"}})),
            "low"
        );
        assert_eq!(effort(Backend::API_KEY, json!({})), Value::Null);
        let none = OpenAiResponses::new(Backend {
            efforts: &[],
            ..Backend::API_KEY
        });
        let mut body = max;
        body["messages"] = json!([{"role": "user", "content": "x"}]);
        let out = none.request(&body, "m", "s").unwrap();
        assert!(out.get("reasoning").is_none() && out.get("include").is_none());
    }

    #[test]
    fn a_patch_becomes_the_changes_of_edit() {
        let input = patch_input(PATCH);
        assert_eq!(
            input["changes"],
            json!([
                {"path": "a.rs", "old": "    one();\n}\n", "new": "    two();\n}\n"},
                {"path": "b.txt", "create": "hello\n"},
                {"path": "c.txt", "delete": true}
            ])
        );
        assert_eq!(input["then"], "cargo check");
        assert_eq!(input["patch"], PATCH);
        let moved =
            patch_input("*** Begin Patch\n*** Update File: a\n*** Move to: b\n*** End Patch");
        assert_eq!(moved["changes"], json!([{"path": "a", "move_to": "b"}]));
        let added =
            patch_input("*** Begin Patch\n*** Update File: a\n@@ use x;\n+use y;\n*** End Patch");
        assert_eq!(
            added["changes"],
            json!([{"path": "a", "old": "use x;\n", "new": "use x;\nuse y;\n"}])
        );
        for (patch, why) in [
            ("nonsense", "Begin Patch"),
            ("*** Begin Patch\n*** End Patch", "changes no file"),
            (
                "*** Begin Patch\n*** Update File: a\n+x\n*** End Patch",
                "says where",
            ),
            (
                "*** Begin Patch\n*** Add File: a\nx\n*** End Patch",
                "not part of a patch",
            ),
        ] {
            let input = patch_input(patch);
            let said = input["changes"].as_str().unwrap();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn edit_is_a_freeform_tool_and_its_history_is_the_same_patch() {
        let call = json!({"type": "response.output_item.done", "output_index": 0,
            "item": {"type": "custom_tool_call", "id": "ctc_1", "call_id": "call_p", "name": "edit", "input": PATCH}});
        let done = json!({"type": "response.completed", "response": {"status": "completed"}});
        let (content, _) = assembled(&streamed(&sse(&[call, done]), 0).0);
        let by_claude = json!({"type": "tool_use", "id": "toolu_1", "name": "edit", "input": {"changes": [{"path": "a", "old": "x", "new": "y"}]}});
        let body = json!({"tools": [edit_tool()], "tool_choice": {"type": "tool", "name": "edit"}, "messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": [content[0], by_claude]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_p", "content": "done"},
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "done"}]}]});
        let out = API.request(&body, "m", "s").unwrap();
        assert_eq!(out["tools"][0]["type"], "custom");
        assert_eq!(out["tools"][0]["format"]["syntax"], "lark");
        assert_eq!(
            out["tool_choice"],
            json!({"type": "custom", "name": "edit"})
        );
        assert_eq!(out["input"][1]["type"], "custom_tool_call");
        assert_eq!(out["input"][1]["input"], PATCH);
        assert_eq!(out["input"][2]["type"], "function_call");
        assert_eq!(out["input"][3]["type"], "custom_tool_call_output");
        assert_eq!(out["input"][4]["type"], "function_call_output");
        // Without the option, and without our edit, it is a function like any other.
        for (translator, body) in [
            (PLAIN, body.clone()),
            (API, {
                let mut other = body.clone();
                other["tools"] = json!([{"name": "edit", "input_schema": {"type": "object"}}]);
                other
            }),
        ] {
            let out = translator.request(&body, "m", "s").unwrap();
            assert_eq!(out["tools"][0]["type"], "function");
            assert_eq!(out["input"][1]["type"], "function_call");
        }
    }

    #[test]
    fn a_refusal_is_a_refusal() {
        let events = [
            json!({"type": "response.refusal.delta", "output_index": 0, "item_id": "m", "delta": "I will not."}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": {"type": "message", "id": "m", "content": [{"type": "refusal", "refusal": "I will not."}]}}),
            json!({"type": "response.completed", "response": {"status": "completed"}}),
        ];
        let (content, end) = assembled(&streamed(&sse(&events), 0).0);
        assert_eq!(content, [json!({"type": "text", "text": "I will not."})]);
        assert_eq!(end["delta"]["stop_reason"], "refusal");
    }

    #[test]
    fn a_reply_cut_at_its_length_is_max_tokens_and_drops_the_half_call() {
        let half = json!({"type": "function_call", "id": "fc", "call_id": "c", "name": "Read", "arguments": "{\"fi", "status": "incomplete"});
        let events = [
            json!({"type": "response.output_text.delta", "output_index": 0, "item_id": "m", "delta": "So"}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": half.clone()}),
            json!({"type": "response.incomplete", "response": {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}, "output": [{}, half]}}),
        ];
        let (frames, failed) = streamed(&sse(&events), 0);
        assert_eq!(failed, None);
        let (content, end) = assembled(&frames);
        assert_eq!(content.len(), 1);
        assert_eq!(end["delta"]["stop_reason"], "max_tokens");
        let filtered = json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "content_filter"}}});
        let (_, end) = assembled(&streamed(&sse(&[filtered]), 0).0);
        assert_eq!(end["delta"]["stop_reason"], "refusal");
        let odd = json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "new_reason"}}});
        assert!(streamed(&sse(&[odd]), 0).1.unwrap().contains("new_reason"));
    }

    #[test]
    fn failures_in_mid_stream_keep_their_reason() {
        let text = json!({"type": "response.output_text.delta", "output_index": 0, "delta": "So"});
        // The line Codex's own test replays.
        let long = json!({"type": "response.failed", "sequence_number": 3, "response": {"id": "resp_1", "status": "failed",
            "error": {"code": "context_length_exceeded", "message": "Your input exceeds the context window of this model. Please adjust your input and try again."}}});
        let (frames, failed) = streamed(&sse(&[text.clone(), long]), 0);
        let failed = failed.unwrap();
        assert!(
            failed.starts_with("prompt is too long: openai [context_length_exceeded]"),
            "{failed}"
        );
        assert!(!testkit::text_of(&frames).contains("message_stop"));
        for error in [
            json!({"type": "error", "code": "server_error", "message": "boom", "param": null}),
            json!({"type": "error", "error": {"code": "server_error", "message": "boom"}}),
            json!({"error": {"code": "server_error", "message": "boom"}}),
        ] {
            let failed = streamed(&sse(&[text.clone(), error]), 0).1.unwrap();
            assert_eq!(failed, "openai [server_error]: boom");
        }
        assert!(
            streamed(&sse(&[text]), 0)
                .1
                .unwrap()
                .contains("before the response was finished")
        );
        assert!(
            streamed("data: {not json\n\n", 0)
                .1
                .unwrap()
                .contains("not JSON")
        );
        let bad = json!({"type": "response.output_item.done", "item": {"type": "function_call", "call_id": "c", "name": "Read", "arguments": "{\"a\":"}});
        let (frames, failed) = streamed(&sse(&[bad]), 0);
        assert!(failed.unwrap().contains("not complete JSON"));
        assert!(frames.is_empty(), "no half call reaches the client");
    }

    #[test]
    fn items_without_deltas_or_done_events_are_still_said_once() {
        let done = json!({"type": "response.completed", "response": {"status": "completed", "output": [
            reasoning_item(),
            {"type": "message", "id": "m", "content": [{"type": "output_text", "text": "Hi"}]}]}});
        let (content, end) = assembled(&streamed(&sse(&[done]), 0).0);
        assert_eq!(content[0]["thinking"], "Look first.\n\nThen é.");
        assert_eq!(content[1]["text"], "Hi");
        assert_eq!(end["delta"]["stop_reason"], "end_turn");
    }

    #[test]
    fn a_whole_reply_and_a_gathered_stream_are_the_same_message() {
        let events = exchange();
        let response = events.last().unwrap()["response"].clone();
        let mut whole = response.clone();
        whole["output"][1]["content"] = json!([{"type": "output_text", "text": "Reading both."}]);
        let message = API.response(&whole, "s").unwrap();
        assert_eq!(message["id"], "msg_resp_1");
        assert_eq!(message["stop_reason"], "tool_use");
        assert_eq!(
            message["content"],
            json!(assembled(&streamed(&sse(&events), 0).0).0)
        );
        let mut bare = events.clone();
        bare.last_mut().unwrap()["response"]["output"] = json!([]);
        let gathered = PLAN.whole(sse(&bare).as_bytes()).unwrap();
        assert_eq!(gathered["content"], message["content"]);
        assert!(PLAN.whole(sse(&bare[..4]).as_bytes()).is_err());
        let failed =
            json!({"status": "failed", "error": {"code": "server_error", "message": "boom"}});
        assert_eq!(
            API.response(&failed, "s").unwrap_err().0,
            "openai [server_error]: boom"
        );
    }

    #[test]
    fn http_errors_keep_the_code_and_name_a_long_prompt() {
        let body = br#"{"error":{"message":"Your input exceeds the context window of this model.","type":"invalid_request_error","code":"context_length_exceeded"}}"#;
        let out = API.error(400, body);
        assert_eq!(out["error"]["type"], "invalid_request_error");
        let message = out["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with("prompt is too long: openai 400"),
            "{message}"
        );
        let out = PLAN.error(403, br#"{"detail":"not allowed here"}"#);
        assert!(
            out["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not allowed here")
        );
    }

    #[test]
    fn what_responses_cannot_express_is_refused() {
        let user = |block: Value| json!({"messages": [{"role": "user", "content": [block]}]});
        let with = |field: &str, value: Value| {
            let mut body = json!({"messages": [{"role": "user", "content": "x"}]});
            body[field] = value;
            body
        };
        for body in [
            json!({}),
            with("stop_sequences", json!(["END"])),
            with("top_k", json!(5)),
            with("mcp_servers", json!([{}])),
            with(
                "tools",
                json!([{"type": "web_search_20250305", "name": "web_search"}]),
            ),
            with("tool_choice", json!({"type": "new"})),
            with("output_config", json!({"format": {"type": "xml"}})),
            user(json!({"type": "tool_result", "tool_use_id": "ghost", "content": "x"})),
            user(json!({"type": "image", "source": {"type": "file", "file_id": "f"}})),
            user(json!({"type": "search_result"})),
            json!({"messages": [{"role": "assistant", "content": [{"type": "server_tool_use"}]}]}),
        ] {
            assert!(API.request(&body, "m", "s").is_err(), "{body}");
        }
        assert!(
            API.request(&with("stop_sequences", json!([])), "m", "s")
                .is_ok()
        );
    }
}
