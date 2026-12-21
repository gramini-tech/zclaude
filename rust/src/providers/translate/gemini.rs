//! Google's Gemini `generateContent` and `streamGenerateContent?alt=sse` against Anthropic
//! Messages.
//!
//! Request: system -> `systemInstruction`, messages -> `contents` with roles `user` and
//! `model` (consecutive same-role turns merged), text and images as parts, `tool_use` ->
//! `functionCall`, `tool_result` -> `functionResponse` named from the earlier call, tools
//! -> `functionDeclarations` through a schema sanitiser that keeps only Google's `Schema`
//! fields and resolves `$ref` inline.
//!
//! Thought signatures: Gemini 3 signs the first functionCall of each step and refuses a
//! replay without the signature. Anthropic's `tool_use` has no slot for one, so the
//! translator keeps them in a [`SignatureStore`] keyed by session and `tool_use` id (ids
//! are derived from the call, so the same call translated twice has the same id), and
//! sends Google's documented dummy when one was lost.
//!
//! Reply: candidates -> text and `tool_use` blocks only (a thought part gives the client
//! nothing; its signature is stored for the call it belongs to, so the plan's rule holds:
//! a foreign thinking block never reaches Claude Code, which could carry it to Anthropic);
//! `usageMetadata` -> usage;
//! `STOP` -> `end_turn` (or `tool_use` beside a call), `MAX_TOKENS` -> `max_tokens`, and
//! every other finish reason, a blocked prompt or empty candidates -> [`Unsupported`],
//! never `end_turn` (Claude Code stops silently on `end_turn`: `LiteLLM` #47576).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::{Blocks, Sse, Usage, arr, flag, n, s, stable_id, system_text, tool_names};
use crate::providers::{StreamTranslator, Translator, Unsupported};

/// Google's documented stand-in for a lost signature: it skips the validator.
pub const DUMMY_SIGNATURE: &str = "skip_thought_signature_validator";

const NO_DESCRIPTION: &str = "(no description provided)";

/// The formats Google's `Schema.format` takes; any other format is dropped.
const FORMATS: &[&str] = &[
    "int32",
    "int64",
    "uint32",
    "uint64",
    "float",
    "double",
    "date-time",
    "enum",
];

/// Budgets below each, by Anthropic's `budget_tokens`, map to Gemini's `thinkingLevel`.
const THINKING_LEVELS: &[(u64, &str)] = &[(8_192, "low"), (32_768, "medium"), (u64::MAX, "high")];

/// What an enabled thinking without a budget reserves from the output.
const THINKING_RESERVE_MIN: u64 = 1_024;

// ---------------------------------------------------------------------------------------
// The signature store.

/// The thought signatures of a session's tool calls, keyed by `tool_use` id. The driver
/// owns one and persists it across restarts; the translator reads and writes it.
pub trait SignatureStore: Send + Sync {
    fn get(&self, session: &str, tool_use_id: &str) -> Option<String>;
    fn put(&self, session: &str, tool_use_id: &str, signature: &str);
}

/// The in-memory store, with a JSON form a disk store can write and read.
#[derive(Debug, Default)]
pub struct MemorySignatures(Mutex<HashMap<String, HashMap<String, String>>>);

impl MemorySignatures {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything held, as `{session: {tool_use_id: signature}}`.
    #[must_use]
    pub fn snapshot(&self) -> Value {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Value::Object(
            held.iter()
                .map(|(session, calls)| {
                    (
                        session.clone(),
                        Value::Object(
                            calls
                                .iter()
                                .map(|(id, sig)| (id.clone(), Value::String(sig.clone())))
                                .collect::<Map<String, Value>>(),
                        ),
                    )
                })
                .collect(),
        )
    }

    /// The store a [`Self::snapshot`] wrote.
    ///
    /// # Errors
    ///
    /// The value is not a snapshot.
    pub fn restore(snapshot: &Value) -> Result<Self, String> {
        let mut held = HashMap::new();
        let Some(sessions) = snapshot.as_object() else {
            return Err("a signature snapshot is an object of sessions".to_owned());
        };
        for (session, calls) in sessions {
            let Some(calls) = calls.as_object() else {
                return Err(format!(
                    "session {session} does not map call ids to signatures"
                ));
            };
            let mut map = HashMap::new();
            for (id, sig) in calls {
                let Some(sig) = sig.as_str() else {
                    return Err(format!("the signature of {id} is not a string"));
                };
                map.insert(id.clone(), sig.to_owned());
            }
            held.insert(session.clone(), map);
        }
        Ok(Self(Mutex::new(held)))
    }
}

impl SignatureStore for MemorySignatures {
    fn get(&self, session: &str, tool_use_id: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .and_then(|calls| calls.get(tool_use_id))
            .cloned()
    }

    fn put(&self, session: &str, tool_use_id: &str, signature: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(session.to_owned())
            .or_default()
            .insert(tool_use_id.to_owned(), signature.to_owned());
    }
}

// ---------------------------------------------------------------------------------------
// The translator.

/// Anthropic Messages <-> Gemini `generateContent`.
pub struct Gemini {
    signatures: Arc<dyn SignatureStore>,
}

impl Gemini {
    #[must_use]
    pub const fn new(signatures: Arc<dyn SignatureStore>) -> Self {
        Self { signatures }
    }
}

impl Translator for Gemini {
    fn request(&self, body: &Value, model: &str, session: &str) -> Result<Value, Unsupported> {
        request(body, model, session, self.signatures.as_ref())
    }

    fn response(&self, body: &Value, session: &str) -> Result<Value, Unsupported> {
        response(body, session, self.signatures.as_ref())
    }

    fn stream(&self, session: &str) -> Box<dyn StreamTranslator> {
        Box::new(GeminiStream {
            session: session.to_owned(),
            signatures: Arc::clone(&self.signatures),
            sse: Sse::new(),
            blocks: None,
            usage: Usage::default(),
            calls: 0,
            last_call: None,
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

/// `maxOutputTokens` for an Anthropic `max_tokens`: Anthropic's budget excludes thinking,
/// Gemini's includes it, so the thinking budget is added.
#[must_use]
pub fn max_output_tokens(max_tokens: u64, thinking: Option<&Value>) -> u64 {
    let Some(thinking) = thinking.filter(|t| s(t, "type") == Some("enabled")) else {
        return max_tokens;
    };
    let reserve = match n(thinking, "budget_tokens") {
        Some(budget) if budget > 0 => budget,
        _ => THINKING_RESERVE_MIN.max(max_tokens / 2),
    };
    max_tokens.saturating_add(reserve)
}

/// The `thinkingLevel` for an Anthropic thinking budget.
#[must_use]
pub fn thinking_level(budget: u64) -> &'static str {
    THINKING_LEVELS
        .iter()
        .find(|(below, _)| budget < *below)
        .map_or("high", |(_, level)| *level)
}

fn request(
    body: &Value,
    model: &str,
    session: &str,
    signatures: &dyn SignatureStore,
) -> Result<Value, Unsupported> {
    let messages = arr(body, "messages").ok_or_else(|| Unsupported("no messages".to_owned()))?;
    let names = tool_names(messages);
    let mut contents: Vec<Value> = Vec::new();
    for message in messages {
        let role = match s(message, "role") {
            Some("user") => "user",
            Some("assistant") => "model",
            other => {
                return Err(Unsupported(format!(
                    "message role {other:?} has no Gemini role"
                )));
            }
        };
        let mut parts = Vec::new();
        for block in &blocks(message)? {
            parts.extend(parts_of(block, role, &names)?);
        }
        let same_turn = contents.last().and_then(|c| s(c, "role")) == Some(role);
        if same_turn {
            let existing = contents
                .last_mut()
                .and_then(|c| c.get_mut("parts"))
                .and_then(Value::as_array_mut);
            if let Some(existing) = existing {
                existing.extend(parts);
                continue;
            }
        }
        contents.push(json!({"role": role, "parts": parts}));
    }
    contents.retain(|c| arr(c, "parts").is_some_and(|p| !p.is_empty()));
    sign_calls(&mut contents, session, signatures);
    check_pairs(&contents)?;

    let max_tokens =
        n(body, "max_tokens").ok_or_else(|| Unsupported("no max_tokens".to_owned()))?;
    let mut generation = Map::new();
    generation.insert(
        "maxOutputTokens".to_owned(),
        json!(max_output_tokens(max_tokens, body.get("thinking"))),
    );
    if let Some(stop) = arr(body, "stop_sequences").filter(|s| !s.is_empty()) {
        generation.insert("stopSequences".to_owned(), Value::Array(stop.to_vec()));
    }
    if let Some(config) = thinking_config(body.get("thinking"), model) {
        generation.insert("thinkingConfig".to_owned(), config);
    }

    let mut out = Map::new();
    if let Some(system) = system_text(body)?.filter(|t| !t.trim().is_empty()) {
        out.insert(
            "systemInstruction".to_owned(),
            json!({"parts": [{"text": system}]}),
        );
    }
    out.insert("contents".to_owned(), Value::Array(contents));
    if let Some(declarations) = declarations(body.get("tools"))? {
        out.insert(
            "tools".to_owned(),
            json!([{"functionDeclarations": declarations}]),
        );
    }
    if let Some(choice) = tool_config(body.get("tool_choice"))? {
        out.insert("toolConfig".to_owned(), choice);
    }
    out.insert("generationConfig".to_owned(), Value::Object(generation));
    Ok(Value::Object(out))
}

/// `thinkingConfig` for an Anthropic `thinking` block: a `thinkingLevel` for Gemini 3 and
/// later, the budget itself for 2.5, and nothing when thinking is off or absent (Gemini 4
/// cannot turn thinking off).
fn thinking_config(thinking: Option<&Value>, model: &str) -> Option<Value> {
    let thinking = thinking.filter(|t| s(t, "type") == Some("enabled"))?;
    let budget = n(thinking, "budget_tokens").unwrap_or(0);
    if model.contains("-2.") {
        return Some(json!({"thinkingBudget": budget, "includeThoughts": true}));
    }
    Some(json!({"thinkingLevel": thinking_level(budget), "includeThoughts": true}))
}

fn tool_config(choice: Option<&Value>) -> Result<Option<Value>, Unsupported> {
    let Some(choice) = choice else {
        return Ok(None);
    };
    let config = match s(choice, "type") {
        Some("auto") => json!({"mode": "AUTO"}),
        Some("none") => json!({"mode": "NONE"}),
        Some("any") => json!({"mode": "ANY"}),
        Some("tool") => json!({
            "mode": "ANY",
            "allowedFunctionNames": [s(choice, "name").unwrap_or_default()],
        }),
        other => {
            return Err(Unsupported(format!(
                "tool_choice {other:?} has no Gemini mode"
            )));
        }
    };
    Ok(Some(json!({"functionCallingConfig": config})))
}

/// The content blocks of a message: an array as it is, a string as one text block.
fn blocks(message: &Value) -> Result<Vec<Value>, Unsupported> {
    match message.get("content") {
        Some(Value::Array(blocks)) => Ok(blocks.clone()),
        Some(Value::String(text)) => Ok(vec![json!({"type": "text", "text": text})]),
        _ => Err(Unsupported("a message with no content".to_owned())),
    }
}

fn parts_of(
    block: &Value,
    role: &str,
    names: &HashMap<&str, &str>,
) -> Result<Vec<Value>, Unsupported> {
    match (s(block, "type"), role) {
        (Some("text"), _) => Ok(text_parts(block)),
        (Some("image" | "document"), "user") => Ok(blob_parts(block)),
        (Some("tool_result"), "user") => result_parts(block, names),
        (Some("tool_use"), "model") => call_part(block),
        // Anthropic's thinking is not Gemini's to replay: the model turn's calls are.
        (Some("thinking" | "redacted_thinking"), "model") => Ok(Vec::new()),
        (Some(kind), role) => Err(Unsupported(format!(
            "a {kind} block in a {role} message has no Gemini part"
        ))),
        (None, _) => Err(Unsupported("a block with no type".to_owned())),
    }
}

fn text_parts(block: &Value) -> Vec<Value> {
    match s(block, "text").filter(|t| !t.is_empty()) {
        Some(text) => vec![json!({"text": text})],
        None => Vec::new(),
    }
}

fn blob_parts(block: &Value) -> Vec<Value> {
    let Some((media_type, data)) = super::blob(block) else {
        return Vec::new();
    };
    let part = if data.starts_with("https://") || data.starts_with("http://") {
        json!({"fileData": {"mimeType": media_type, "fileUri": data}})
    } else {
        json!({"inlineData": {"mimeType": media_type, "data": data}})
    };
    vec![part]
}

fn call_part(block: &Value) -> Result<Vec<Value>, Unsupported> {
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
    let id = s(block, "id").unwrap_or_default();
    Ok(vec![
        json!({"functionCall": {"id": id, "name": name, "args": input}}),
    ])
}

fn result_parts(block: &Value, names: &HashMap<&str, &str>) -> Result<Vec<Value>, Unsupported> {
    let id = s(block, "tool_use_id").unwrap_or_default();
    let name = names.get(id).copied().ok_or_else(|| {
        Unsupported(format!(
            "tool_result for {id} whose tool_use is not in the messages"
        ))
    })?;
    let key = if flag(block, "is_error") {
        "error"
    } else {
        "result"
    };
    let content = block.get("content").unwrap_or(&Value::Null);
    let mut parts = vec![json!({"functionResponse": {
        "id": id, "name": name, "response": {key: super::text_content(content)}
    }})];
    // Images in a result follow the response as their own parts (Gemini 3 reads them there).
    if let Some(blocks) = content.as_array() {
        for image in blocks {
            if s(image, "type") == Some("image") {
                parts.extend(blob_parts(image));
            }
        }
    }
    Ok(parts)
}

/// The first `functionCall` of every model turn carries its signature: the one stored when
/// the call was made, else Google's dummy.
fn sign_calls(contents: &mut [Value], session: &str, signatures: &dyn SignatureStore) {
    for content in contents {
        if s(content, "role") != Some("model") {
            continue;
        }
        let Some(first) = content
            .get_mut("parts")
            .and_then(Value::as_array_mut)
            .and_then(|parts| {
                parts
                    .iter_mut()
                    .find(|p| p.get("functionCall").is_some())
                    .map(|p| p.get_mut("functionCall"))
            })
            .flatten()
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let id = first
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let signature = signatures
            .get(session, &id)
            .unwrap_or_else(|| DUMMY_SIGNATURE.to_owned());
        first.insert("thoughtSignature".to_owned(), Value::String(signature));
    }
}

/// Gemini refuses a step whose responses do not answer its calls one for one.
fn check_pairs(contents: &[Value]) -> Result<(), Unsupported> {
    let mut calls = Vec::new();
    for content in contents {
        let Some(parts) = arr(content, "parts") else {
            continue;
        };
        if s(content, "role") == Some("model") {
            calls = parts
                .iter()
                .filter_map(|p| p.get("functionCall").and_then(|c| s(c, "id")))
                .collect();
            continue;
        }
        let responses = parts
            .iter()
            .filter(|p| p.get("functionResponse").is_some())
            .count();
        if responses > 0 && responses != calls.len() {
            return Err(Unsupported(format!(
                "{responses} tool results answer {} tool calls",
                calls.len()
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Tools: the schema sanitiser.

fn declarations(tools: Option<&Value>) -> Result<Option<Vec<Value>>, Unsupported> {
    let Some(tools) = tools else {
        return Ok(None);
    };
    let tools = tools
        .as_array()
        .ok_or_else(|| Unsupported("tools is not an array".to_owned()))?;
    let mut out = Vec::new();
    for tool in tools {
        let name = s(tool, "name").ok_or_else(|| Unsupported("a tool with no name".to_owned()))?;
        let kind = s(tool, "type").unwrap_or("custom");
        let Some(schema) = tool.get("input_schema").filter(|v| v.is_object()) else {
            return Err(Unsupported(format!(
                "tool {name} of type {kind} has no input schema; Gemini takes only functions"
            )));
        };
        out.push(json!({
            "name": name,
            "description": s(tool, "description").unwrap_or(NO_DESCRIPTION),
            "parameters": sanitise_schema(schema)?,
        }));
    }
    Ok(Some(out))
}

/// A JSON Schema reduced to Google's `Schema` fields: the allowlist is `type`, `format`,
/// `title`, `description`, `nullable`, `enum` (strings only), `items`, the size and range
/// limits, `properties`, `required`, `pattern`, `example`, `anyOf` and `propertyOrdering`.
/// `$ref` into `$defs`/`definitions` is resolved inline and a cycle ends in `{}`;
/// `oneOf` and `allOf` become `anyOf` (allOf of objects merges); a type array becomes a
/// type plus `nullable`, or an `anyOf`; a missing description gets one; every other
/// keyword (`additionalProperties`, `readOnly`, `const`, `if`, `default`, ...) is dropped.
/// The root must be an object.
///
/// # Errors
///
/// The root is not an object, or a `$ref` points outside the schema.
pub fn sanitise_schema(schema: &Value) -> Result<Value, Unsupported> {
    let root_type = s(schema, "type");
    let object =
        root_type == Some("object") || (root_type.is_none() && schema.get("properties").is_some());
    if schema.get("$ref").is_none() && !object {
        return Err(Unsupported(format!(
            "a tool schema whose root is {root_type:?}, Gemini needs an object"
        )));
    }
    let cleaner = Cleaner {
        root: schema,
        resolving: Vec::new(),
    };
    let mut out = cleaner.clean(schema)?;
    if s(&out, "type") != Some("OBJECT") && arr(&out, "anyOf").is_none() {
        return Err(Unsupported(
            "a tool schema whose root is not an object; Gemini needs one".to_owned(),
        ));
    }
    // The function's own description stands above; a placeholder here says nothing.
    let placeholder = out.get("description").and_then(Value::as_str) == Some(NO_DESCRIPTION);
    if let Some(object) = out.as_object_mut()
        && placeholder
    {
        object.remove("description");
    }
    Ok(out)
}

struct Cleaner<'a> {
    root: &'a Value,
    /// The `$ref`s being resolved, a cycle's guard.
    resolving: Vec<String>,
}

impl Cleaner<'_> {
    fn clean(&self, node: &Value) -> Result<Value, Unsupported> {
        if let Some(reference) = s(node, "$ref") {
            return self.resolve(reference, node);
        }
        let Some(node) = node.as_object() else {
            return Ok(json!({"description": NO_DESCRIPTION}));
        };
        let types: Vec<&str> = match node.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let nullable = types.contains(&"null");
        let concrete: Vec<&str> = types.iter().copied().filter(|t| *t != "null").collect();
        match concrete.as_slice() {
            [] => self.build(node, None, nullable),
            [one] => self.build(node, Some(one), nullable),
            many => {
                let members = many
                    .iter()
                    .map(|t| self.build(node, Some(t), nullable))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(json!({
                    "description": Self::description(node),
                    "anyOf": members,
                }))
            }
        }
    }

    /// `#/$defs/Name` (any JSON pointer into the schema) replaced by its definition. A
    /// definition still being resolved (a recursive schema) ends in an unconstrained node.
    /// Keywords written beside the `$ref` override the definition's.
    fn resolve(&self, reference: &str, node: &Value) -> Result<Value, Unsupported> {
        if self.resolving.iter().any(|r| r == reference) {
            return Ok(json!({"description": NO_DESCRIPTION}));
        }
        let pointer = reference
            .strip_prefix("#/")
            .ok_or_else(|| Unsupported(format!("$ref {reference} points outside the schema")))?;
        let mut target: &Value = self.root;
        for key in pointer.split('/') {
            target = target
                .get(key)
                .ok_or_else(|| Unsupported(format!("$ref {reference} is not in the schema")))?;
        }
        let mut merged = target.clone();
        if let Some(beside) = node.as_object() {
            let Some(object) = merged.as_object_mut() else {
                return Err(Unsupported(format!(
                    "$ref {reference} resolves to a schema that is not an object"
                )));
            };
            for (key, value) in beside {
                if key != "$ref" {
                    object.insert(key.clone(), value.clone());
                }
            }
        }
        let mut resolving = self.resolving.clone();
        resolving.push(reference.to_owned());
        Cleaner {
            root: self.root,
            resolving,
        }
        .clean(&merged)
    }

    /// One schema node of one type (or none): the allowlisted keywords.
    fn build(
        &self,
        node: &Map<String, Value>,
        ty: Option<&str>,
        nullable: bool,
    ) -> Result<Value, Unsupported> {
        let mut out = Map::new();
        let inferred = ty.or_else(|| infer_type(node)).or_else(|| {
            (node.get("enum").is_some() || node.get("const").is_some()).then_some("string")
        });
        if let Some(t) = inferred {
            out.insert("type".to_owned(), json!(google_type(t)));
        }
        if let Some(format) = node
            .get("format")
            .and_then(Value::as_str)
            .filter(|f| FORMATS.contains(f))
        {
            out.insert("format".to_owned(), Value::String(format.to_owned()));
        }
        if let Some(Value::String(title)) = node.get("title") {
            out.insert("title".to_owned(), Value::String(title.clone()));
        }
        out.insert(
            "description".to_owned(),
            Value::String(Self::description(node)),
        );
        if nullable {
            out.insert("nullable".to_owned(), Value::Bool(true));
        }
        if let Some(values) = Self::string_enum(node) {
            out.insert("enum".to_owned(), Value::Array(values));
        }
        if let Some(item) = node.get("items").filter(|i| i.is_object() || i.is_array()) {
            let first = item
                .as_array()
                .map_or(item, |items| items.first().unwrap_or(&Value::Null));
            out.insert("items".to_owned(), self.clean(first)?);
        }
        Self::limits(node, &mut out);
        if let Some(example) = node.get("example").or_else(|| {
            node.get("examples")
                .and_then(Value::as_array)
                .and_then(|examples| examples.first())
        }) {
            out.insert("example".to_owned(), example.clone());
        }
        self.properties(node, &mut out)?;
        self.unions(node, &mut out)?;
        Ok(Value::Object(out))
    }

    /// `enum` when every value is a string, or a string `const`.
    fn string_enum(node: &Map<String, Value>) -> Option<Vec<Value>> {
        let values = match node.get("enum").and_then(Value::as_array) {
            Some(values) => values.clone(),
            None => vec![Value::String(node.get("const")?.as_str()?.to_owned())],
        };
        values.iter().all(Value::is_string).then_some(values)
    }

    /// The size and range limits Google keeps.
    fn limits(node: &Map<String, Value>, out: &mut Map<String, Value>) {
        for key in [
            "minItems",
            "maxItems",
            "minProperties",
            "maxProperties",
            "minLength",
            "maxLength",
        ] {
            if let Some(v @ Value::Number(_)) = node.get(key) {
                out.insert(key.to_owned(), v.clone());
            }
        }
        for key in ["minimum", "maximum"] {
            if let Some(v @ (Value::Number(_) | Value::String(_))) = node.get(key) {
                out.insert(key.to_owned(), v.clone());
            }
        }
        if let Some(Value::String(pattern)) = node.get("pattern") {
            out.insert("pattern".to_owned(), Value::String(pattern.clone()));
        }
    }

    /// `properties`, `required` (only names that are properties) and `propertyOrdering`
    /// (the schema's own order unless it names one).
    fn properties(
        &self,
        node: &Map<String, Value>,
        out: &mut Map<String, Value>,
    ) -> Result<(), Unsupported> {
        let Some(props) = node.get("properties").and_then(Value::as_object) else {
            return Ok(());
        };
        let mut properties = Map::new();
        let mut order = Vec::new();
        for (key, prop) in props {
            properties.insert(key.clone(), self.clean(prop)?);
            order.push(Value::String(key.clone()));
        }
        out.insert("properties".to_owned(), Value::Object(properties));
        out.insert(
            "propertyOrdering".to_owned(),
            node.get("propertyOrdering")
                .and_then(Value::as_array)
                .map_or(Value::Array(order), |given| {
                    Value::Array(
                        given
                            .iter()
                            .filter(|k| k.as_str().is_some_and(|k| props.contains_key(k)))
                            .cloned()
                            .collect(),
                    )
                }),
        );
        out.entry("type".to_owned())
            .or_insert_with(|| json!("OBJECT"));
        if let Some(required) = node.get("required").and_then(Value::as_array) {
            let required: Vec<Value> = required
                .iter()
                .filter(|r| r.as_str().is_some_and(|r| props.contains_key(r)))
                .cloned()
                .collect();
            if !required.is_empty() {
                out.insert("required".to_owned(), Value::Array(required));
            }
        }
        Ok(())
    }

    /// `oneOf`, `anyOf` and `allOf` as `anyOf` members; an `allOf` whose members are all
    /// objects folds them into this node instead (properties, required and limits).
    fn unions(
        &self,
        node: &Map<String, Value>,
        out: &mut Map<String, Value>,
    ) -> Result<(), Unsupported> {
        let all_of = node
            .get("allOf")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if !all_of.is_empty() && all_of.iter().all(Self::objectish) {
            for member in all_of {
                let built = self.clean(member)?;
                if let Some(built) = built.as_object() {
                    fold_object(out, built);
                }
            }
            return Ok(());
        }
        let Some(members) = node
            .get("oneOf")
            .or_else(|| node.get("anyOf"))
            .or_else(|| node.get("allOf"))
            .and_then(Value::as_array)
        else {
            return Ok(());
        };
        let members = members
            .iter()
            .map(|m| self.clean(m))
            .collect::<Result<Vec<_>, _>>()?;
        out.insert("anyOf".to_owned(), Value::Array(members));
        Ok(())
    }

    fn objectish(member: &Value) -> bool {
        matches!(member.get("type"), Some(Value::String(t)) if t == "object")
            || member.get("properties").is_some()
    }

    fn description(node: &Map<String, Value>) -> String {
        node.get("description")
            .and_then(Value::as_str)
            .unwrap_or(NO_DESCRIPTION)
            .to_owned()
    }
}

/// A folded `allOf` member: its properties, required names and limits join the node's,
/// the node's own winning where both name one.
fn fold_object(out: &mut Map<String, Value>, member: &Map<String, Value>) {
    if let Some(props) = member.get("properties").and_then(Value::as_object) {
        let target = out
            .entry("properties".to_owned())
            .or_insert_with(|| json!({}));
        if let Some(target) = target.as_object_mut() {
            for (key, prop) in props {
                target.entry(key.clone()).or_insert_with(|| prop.clone());
            }
        }
        out.entry("type".to_owned())
            .or_insert_with(|| json!("OBJECT"));
    }
    for key in ["required", "propertyOrdering"] {
        let Some(names) = member.get(key).and_then(Value::as_array) else {
            continue;
        };
        let joined = out
            .entry(key.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(joined) = joined.as_array_mut() {
            for name in names {
                if !joined.contains(name) {
                    joined.push(name.clone());
                }
            }
        }
    }
    for key in ["minProperties", "maxProperties"] {
        if let Some(limit) = member.get(key) {
            out.entry(key.to_owned()).or_insert_with(|| limit.clone());
        }
    }
    if let Some(description) = member.get("description").and_then(Value::as_str) {
        if description == NO_DESCRIPTION {
            return;
        }
        let own = out
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let joined = if own.is_empty() || own == NO_DESCRIPTION {
            description.to_owned()
        } else {
            format!("{own}; {description}")
        };
        out.insert("description".to_owned(), Value::String(joined));
    }
}

fn google_type(ty: &str) -> &'static str {
    match ty {
        "string" => "STRING",
        "integer" => "INTEGER",
        "number" => "NUMBER",
        "boolean" => "BOOLEAN",
        "array" => "ARRAY",
        _ => "OBJECT",
    }
}

/// The type a node implies without saying it.
fn infer_type(node: &Map<String, Value>) -> Option<&'static str> {
    if node.get("properties").is_some() {
        Some("object")
    } else if node.get("items").is_some() {
        Some("array")
    } else if node.get("enum").is_some() {
        Some("string")
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------
// Reply.

/// One `GenerateContentResponse`, streamed or not.
struct Chunk<'a> {
    parts: Vec<&'a Value>,
    finish: Option<&'a str>,
    usage: Option<Usage>,
    model: Option<&'a str>,
    id: Option<&'a str>,
    blocked: Option<Unsupported>,
    /// No candidate in the body at all.
    empty: bool,
}

fn read_chunk(body: &Value) -> Chunk<'_> {
    if let Some(reason) = body.get("promptFeedback").and_then(|f| s(f, "blockReason")) {
        return Chunk {
            parts: Vec::new(),
            finish: None,
            usage: None,
            model: None,
            id: None,
            blocked: Some(Unsupported(format!(
                "Gemini blocked the prompt (blockReason {reason})"
            ))),
            empty: true,
        };
    }
    let Some(first) = arr(body, "candidates").and_then(<[Value]>::first) else {
        // No candidate at all: a streamed chunk that carries usage alone.
        return Chunk {
            parts: Vec::new(),
            finish: None,
            usage: body.get("usageMetadata").map(usage_of),
            model: s(body, "modelVersion"),
            id: s(body, "responseId"),
            blocked: None,
            empty: true,
        };
    };
    Chunk {
        parts: first
            .get("content")
            .and_then(|c| arr(c, "parts"))
            .map(|parts| parts.iter().collect())
            .unwrap_or_default(),
        finish: s(first, "finishReason").filter(|r| *r != "FINISH_REASON_UNSPECIFIED"),
        usage: body.get("usageMetadata").map(usage_of),
        model: s(body, "modelVersion"),
        id: s(body, "responseId"),
        blocked: None,
        empty: false,
    }
}

/// `usageMetadata` as Anthropic counts it: `promptTokenCount` includes the cached tokens.
fn usage_of(meta: &Value) -> Usage {
    let cached = n(meta, "cachedContentTokenCount").unwrap_or(0);
    Usage {
        input_tokens: n(meta, "promptTokenCount")
            .unwrap_or(0)
            .saturating_sub(cached),
        cache_read_input_tokens: cached,
        cache_creation_input_tokens: 0,
        output_tokens: n(meta, "candidatesTokenCount").unwrap_or(0)
            + n(meta, "thoughtsTokenCount").unwrap_or(0),
    }
}

/// How a reply ended, or the failure it ended on.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Stop,
    MaxTokens,
    Failed(Unsupported),
}

fn end_of(reason: &str) -> End {
    match reason {
        "STOP" => End::Stop,
        "MAX_TOKENS" => End::MaxTokens,
        other => End::Failed(Unsupported(format!(
            "Gemini stopped with finishReason {other}"
        ))),
    }
}

fn stop_reason(end: &End, has_call: bool) -> &'static str {
    match end {
        End::MaxTokens => "max_tokens",
        End::Stop if has_call => "tool_use",
        End::Stop => "end_turn",
        End::Failed(_) => "pause_turn",
    }
}

/// What one part of a candidate's content is for the client. A thought part is none of
/// these: the client gets text and `tool_use` only, never a thinking block (a foreign
/// signature in one reaches Anthropic if the session later falls back to an Anthropic
/// account, which drops or refuses it); its signature goes to the store for the call it
/// belongs to.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Call {
        id: String,
        name: String,
        input: Value,
    },
}

/// The parts of a candidate as pieces; each call's id is derived from the session, its
/// name, its number in the reply and its arguments. A call's `thoughtSignature` goes to
/// the store under that id; a signature that arrives in a part of its own (a thought part,
/// or a bare signature part) is stored for the call before it when that call came
/// without one. `last_call` is the id of the latest call so far.
fn pieces(
    parts: &[&Value],
    session: &str,
    signatures: &dyn SignatureStore,
    call_no: &mut usize,
    last_call: &mut Option<String>,
) -> Result<Vec<Piece>, Unsupported> {
    let mut out = Vec::new();
    for part in parts {
        let signature = s(part, "thoughtSignature").unwrap_or_default();
        if let Some(call) = part.get("functionCall") {
            let name = s(call, "name")
                .ok_or_else(|| Unsupported("a functionCall with no name".to_owned()))?;
            let input = match call.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(input @ Value::Object(_)) => input.clone(),
                Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
                    Ok(input @ Value::Object(_)) => input,
                    _ => {
                        return Err(Unsupported(format!(
                            "functionCall {name} arguments are not a JSON object"
                        )));
                    }
                },
                Some(_) => {
                    return Err(Unsupported(format!(
                        "functionCall {name} arguments are not a JSON object"
                    )));
                }
            };
            let id = stable_id(
                "toolu_",
                session,
                &[name, &call_no.to_string(), &input.to_string()],
            );
            *call_no += 1;
            if !signature.is_empty() {
                signatures.put(session, &id, signature);
            }
            *last_call = Some(id.clone());
            out.push(Piece::Call {
                id,
                name: name.to_owned(),
                input,
            });
        } else if flag(part, "thought") || !signature.is_empty() {
            // A thought part, or a signature on its own: nothing for the client.
            if !signature.is_empty()
                && let Some(previous) = last_call.as_deref()
                && signatures.get(session, previous).is_none()
            {
                signatures.put(session, previous, signature);
            }
        } else if let Some(text) = s(part, "text").filter(|t| !t.is_empty()) {
            out.push(Piece::Text(text.to_owned()));
        } else if part.get("text").is_some() {
            // An empty text part.
        } else if !part.as_object().is_none_or(Map::is_empty) {
            return Err(Unsupported(
                "a Gemini part with neither text, thought nor functionCall".to_owned(),
            ));
        }
    }
    Ok(out)
}

fn response(
    body: &Value,
    session: &str,
    signatures: &dyn SignatureStore,
) -> Result<Value, Unsupported> {
    let chunk = read_chunk(body);
    if let Some(blocked) = chunk.blocked {
        return Err(blocked);
    }
    if chunk.empty {
        return Err(Unsupported(
            "a Gemini reply with empty candidates".to_owned(),
        ));
    }
    let finish = chunk
        .finish
        .ok_or_else(|| Unsupported("a Gemini reply with no finishReason".to_owned()))?;
    let end = end_of(finish);
    if let End::Failed(e) = &end {
        return Err(e.clone());
    }
    let mut call_no = 0;
    let mut last_call = None;
    let pieces = pieces(
        &chunk.parts,
        session,
        signatures,
        &mut call_no,
        &mut last_call,
    )?;
    let content = blocks_of(&pieces);
    let has_call = content.iter().any(|b| s(b, "type") == Some("tool_use"));
    Ok(json!({
        "id": format!("msg_{}", chunk.id.unwrap_or("gemini").replace(['/', '.'], "_")),
        "type": "message",
        "role": "assistant",
        "model": chunk.model.unwrap_or("gemini"),
        "content": content,
        "stop_reason": stop_reason(&end, has_call),
        "stop_sequence": Value::Null,
        "usage": chunk.usage.unwrap_or_default().json(),
    }))
}

/// Pieces as Anthropic content blocks: a run of text is one block, each call is one
/// `tool_use`.
fn blocks_of(pieces: &[Piece]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => {
                let joins = out
                    .last()
                    .and_then(|b| s(b, "type"))
                    .is_some_and(|kind| kind == "text");
                if joins {
                    append_text(out.last_mut(), text);
                } else {
                    out.push(json!({"type": "text", "text": text}));
                }
            }
            Piece::Call { id, name, input } => out.push(json!({
                "type": "tool_use", "id": id, "name": name, "input": input
            })),
        }
    }
    out
}

fn append_text(block: Option<&mut Value>, text: &str) {
    if let Some(Value::String(own)) = block.and_then(|b| b.get_mut("text")) {
        own.push_str(text);
    }
}

// ---------------------------------------------------------------------------------------
// Stream.

struct GeminiStream {
    session: String,
    signatures: Arc<dyn SignatureStore>,
    sse: Sse,
    blocks: Option<Blocks>,
    usage: Usage,
    /// Calls so far, so a call's id is the same as in a whole reply.
    calls: usize,
    /// The latest call's id, for a signature that arrives in a part of its own.
    last_call: Option<String>,
    ended: bool,
    failure: Option<Unsupported>,
}

impl GeminiStream {
    /// One `data:` payload.
    fn data(&mut self, data: &str) -> Vec<Bytes> {
        if self.ended || data.trim() == "[DONE]" {
            return Vec::new();
        }
        let Ok(body) = serde_json::from_str::<Value>(data) else {
            self.fail("Gemini sent a chunk that is not JSON");
            return Vec::new();
        };
        self.chunk(&body)
    }

    fn chunk(&mut self, body: &Value) -> Vec<Bytes> {
        let chunk = read_chunk(body);
        if let Some(blocked) = chunk.blocked {
            self.fail(&blocked.0);
            return Vec::new();
        }
        if let Some(usage) = chunk.usage {
            self.usage = usage;
        }
        let mut out = Vec::new();
        if self.blocks.is_none() {
            let model = chunk.model.unwrap_or("gemini");
            let id = format!(
                "msg_{}",
                chunk.id.unwrap_or("gemini").replace(['/', '.'], "_")
            );
            self.blocks = Some(Blocks::new(model, id));
        }
        // A failure finish reason is the reply's own verdict: it comes before any
        // malformed part in the same chunk.
        if let Some(finish) = chunk.finish
            && let End::Failed(e) = end_of(finish)
        {
            self.fail(&e.0);
            return out;
        }
        let pieces = match pieces(
            &chunk.parts,
            &self.session,
            self.signatures.as_ref(),
            &mut self.calls,
            &mut self.last_call,
        ) {
            Ok(pieces) => pieces,
            Err(e) => {
                self.fail(&e.0);
                return out;
            }
        };
        let Some(blocks) = self.blocks.as_mut() else {
            return out;
        };
        if !blocks.started() && (!pieces.is_empty() || chunk.finish.is_some()) {
            out.extend(blocks.start(self.usage));
        }
        for piece in &pieces {
            match piece {
                Piece::Text(text) => out.extend(blocks.text(text)),
                Piece::Call { id, name, input } => {
                    out.extend(blocks.tool_use(id, name, input));
                }
            }
        }
        if let Some(finish) = chunk.finish {
            let has_call = self.calls > 0;
            out.extend(blocks.end(stop_reason(&end_of(finish), has_call), self.usage));
            self.ended = true;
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

impl StreamTranslator for GeminiStream {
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
            return Err(Unsupported(
                "the Gemini stream ended without a finishReason".to_owned(),
            ));
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// Errors.

/// Anthropic's error type for an HTTP status, and the message: Gemini's status word, the
/// `ErrorInfo` reason, the `QuotaFailure` quota ids, the `RetryInfo` delay and the text.
#[must_use]
pub fn error_message(status: u16, body: &[u8]) -> (&'static str, String) {
    let kind = match status {
        400 | 404 | 413 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        429 => "rate_limit_error",
        503 => "overloaded_error",
        _ => "api_error",
    };
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let error = parsed
        .as_ref()
        .and_then(|p| p.get("error"))
        .unwrap_or(&Value::Null);
    let mut text = format!("gemini {status}");
    if let Some(word) = s(error, "status").filter(|w| !w.is_empty()) {
        text.push(' ');
        text.push_str(word);
    }
    let mut quotas = Vec::new();
    let mut retry = None;
    for detail in arr(error, "details").unwrap_or(&[]) {
        let kind = s(detail, "@type").unwrap_or_default();
        if let Some(reason) = s(detail, "reason").filter(|_| kind.ends_with("ErrorInfo")) {
            let _ = write!(text, " [{reason}]");
        }
        if kind.ends_with("QuotaFailure") {
            for violation in arr(detail, "violations").unwrap_or(&[]) {
                if let Some(quota) = s(violation, "quotaId") {
                    quotas.push(quota.to_owned());
                }
            }
        }
        if kind.ends_with("RetryInfo") {
            retry = s(detail, "retryDelay");
        }
    }
    if !quotas.is_empty() {
        let _ = write!(text, " (quota {})", quotas.join(", "));
    }
    if let Some(retry) = retry {
        let _ = write!(text, " (retry after {retry})");
    }
    let message = match s(error, "message").filter(|m| !m.trim().is_empty()) {
        Some(message) => message.to_owned(),
        None => String::from_utf8_lossy(body).trim().to_owned(),
    };
    (kind, format!("{text}: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::translate::testkit;

    fn translator(store: Arc<MemorySignatures>) -> Gemini {
        Gemini::new(store)
    }

    fn request_fixture() -> Value {
        testkit::parse(include_str!("fixtures/anthropic_request.json"))
    }

    fn parallel_reply() -> Value {
        testkit::parse(include_str!("fixtures/gemini_parallel_calls.json"))
    }

    /// Feeds a whole wire to a stream in one piece.
    fn streamed(
        t: &Gemini,
        session: &str,
        wire: &str,
    ) -> (Vec<Bytes>, Result<Vec<Bytes>, Unsupported>) {
        let mut stream = t.stream(session);
        let mut frames = stream.feed(wire.as_bytes());
        match stream.finish() {
            Ok(tail) => frames.extend(tail),
            Err(e) => return (frames, Err(e)),
        }
        (frames, Ok(Vec::new()))
    }

    /// Re-records `gemini_expected_request.json` after a deliberate rule change
    /// (`cargo test --lib -- --ignored record_`). Not part of a run.
    #[test]
    #[ignore = "records the expected request fixture"]
    fn record_expected_request() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t
            .request(&request_fixture(), "gemini-3-pro-preview", "s-research")
            .unwrap();
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/providers/translate/fixtures/gemini_expected_request.json"
        );
        std::fs::write(path, serde_json::to_string_pretty(&out).unwrap() + "\n").unwrap();
    }

    #[test]
    fn a_research_exchange_becomes_the_gemini_request() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t
            .request(&request_fixture(), "gemini-3-pro-preview", "s-research")
            .unwrap();
        let expected = testkit::parse(include_str!("fixtures/gemini_expected_request.json"));
        if out != expected {
            let a = serde_json::to_string_pretty(&out).unwrap();
            let b = serde_json::to_string_pretty(&expected).unwrap();
            for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
                assert_ne!(x, y, "line {}: got {x:?}, expected {y:?}", i + 1);
            }
            panic!("same prefix, different length: {} vs {a}", b.len());
        }
    }

    #[test]
    fn the_request_drops_what_gemini_has_no_use_for() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t
            .request(&request_fixture(), "gemini-3-pro-preview", "s")
            .unwrap();
        let text = out.to_string();
        for gone in [
            "x-anthropic-billing-header",
            "cache_control",
            "temperature",
            "top_p",
            "top_k",
            "\"stream\"",
            "readOnly",
            "additionalProperties",
            "$ref",
            "oneOf",
            "allOf",
            "$comment",
        ] {
            assert!(!text.contains(gone), "{gone} reached Gemini: {text}");
        }
        let config = &out.get("generationConfig").unwrap();
        assert_eq!(
            config
                .get("thinkingConfig")
                .unwrap()
                .get("thinkingLevel")
                .unwrap(),
            "medium"
        );
        assert_eq!(
            config
                .get("thinkingConfig")
                .unwrap()
                .get("includeThoughts")
                .unwrap(),
            &json!(true)
        );
        assert_eq!(config.get("maxOutputTokens").unwrap(), &json!(18_000));
        assert_eq!(out.get("tools").unwrap().as_array().unwrap().len(), 1);
        assert_eq!(
            out.get("toolConfig")
                .unwrap()
                .get("functionCallingConfig")
                .unwrap()
                .get("mode")
                .unwrap(),
            "AUTO"
        );
    }

    #[test]
    fn consecutive_turns_of_one_role_merge_and_parallel_calls_pair_with_their_results() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t
            .request(&request_fixture(), "gemini-3-pro-preview", "s")
            .unwrap();
        let contents = out.get("contents").unwrap().as_array().unwrap();
        let roles: Vec<&str> = contents.iter().map(|c| s(c, "role").unwrap()).collect();
        assert_eq!(
            roles,
            ["user", "model", "user", "model", "user", "model", "user"]
        );
        // The two calls of step 2 are one model turn; both results, one user turn, in order.
        let step = &contents[1].get("parts").unwrap().as_array().unwrap();
        assert_eq!(step.len(), 2, "call, call");
        let results = &contents[2].get("parts").unwrap().as_array().unwrap();
        let kinds: Vec<String> = results
            .iter()
            .map(|p| p.as_object().unwrap().keys().next().unwrap().clone())
            .collect();
        assert_eq!(kinds, ["functionResponse", "functionResponse", "text"]);
        let first = results[0].get("functionResponse").unwrap();
        assert_eq!(first.get("name").unwrap(), "Grep");
        assert_eq!(first.get("id").unwrap(), "toolu_01");
        assert_eq!(
            first.get("response").unwrap().get("result").unwrap(),
            "src/router.rs:41: fn pick_account("
        );
        let failed = results[1].get("functionResponse").unwrap();
        assert_eq!(failed.get("name").unwrap(), "Glob");
        assert_eq!(
            failed.get("response").unwrap().get("error").unwrap(),
            "glob timed out after 10s"
        );
        // A result with an image: the response, then the image as its own part.
        let with_image = &contents[4].get("parts").unwrap().as_array().unwrap();
        assert_eq!(with_image.len(), 2);
        assert_eq!(
            with_image[1]
                .get("inlineData")
                .unwrap()
                .get("mimeType")
                .unwrap(),
            "image/png"
        );
    }

    #[test]
    fn an_anthropic_thinking_block_in_history_is_not_replayed_and_the_first_call_is_signed() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t
            .request(&request_fixture(), "gemini-3-pro-preview", "s")
            .unwrap();
        let step = &out.get("contents").unwrap().as_array().unwrap()[1];
        let parts = step.get("parts").unwrap().as_array().unwrap();
        assert_eq!(parts.len(), 2, "the thinking block gives no part: {step}");
        assert!(
            !step.to_string().contains("\"thought\":true"),
            "nothing of it is replayed: {step}"
        );
        let call = parts[0].get("functionCall").unwrap();
        assert_eq!(
            call.get("thoughtSignature").unwrap(),
            DUMMY_SIGNATURE,
            "never called through Gemini: the dummy"
        );
        assert!(
            parts[1]
                .get("functionCall")
                .unwrap()
                .get("thoughtSignature")
                .is_none(),
            "only the first call of a step"
        );
    }

    #[test]
    fn a_replayed_call_carries_its_stored_signature() {
        let store = Arc::new(MemorySignatures::new());
        let t = translator(Arc::clone(&store));
        let reply = t.response(&parallel_reply(), "s").unwrap();
        let calls: Vec<&Value> = reply
            .get("content")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| s(b, "type") == Some("tool_use"))
            .collect();
        assert_eq!(calls.len(), 2);
        let id_a = s(calls[0], "id").unwrap();
        let id_b = s(calls[1], "id").unwrap();
        assert_eq!(store.get("s", id_a).as_deref(), Some("sig-call-a"));
        assert_eq!(store.get("s", id_b).as_deref(), Some("sig-call-b"));
        // Claude Code replays the two calls in its next request.
        let next_request = json!({"max_tokens": 10, "messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": calls},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id_a, "content": "ok"},
                {"type": "tool_result", "tool_use_id": id_b, "content": "ok"}
            ]}
        ]});
        let out = t
            .request(&next_request, "gemini-3-pro-preview", "s")
            .unwrap();
        let parts = out.get("contents").unwrap().as_array().unwrap()[1]
            .get("parts")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(
            parts[0]
                .get("functionCall")
                .unwrap()
                .get("thoughtSignature")
                .unwrap(),
            "sig-call-a"
        );
        assert!(
            parts[1]
                .get("functionCall")
                .unwrap()
                .get("thoughtSignature")
                .is_none()
        );
        // Another session never made the call: the dummy.
        let other = t
            .request(&next_request, "gemini-3-pro-preview", "elsewhere")
            .unwrap();
        let first = other.get("contents").unwrap().as_array().unwrap()[1]
            .get("parts")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get("functionCall")
            .unwrap();
        assert_eq!(first.get("thoughtSignature").unwrap(), DUMMY_SIGNATURE);
    }

    #[test]
    fn a_tool_result_without_its_call_is_an_explicit_error() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let body = json!({"max_tokens": 10, "messages": [
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "ghost", "content": "x"}]}
        ]});
        let err = t.request(&body, "m", "s").unwrap_err();
        assert!(err.0.contains("ghost"), "{}", err.0);
    }

    #[test]
    fn results_that_do_not_answer_the_calls_are_an_explicit_error() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let body = json!({"max_tokens": 10, "messages": [
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "a", "name": "Read", "input": {}},
                {"type": "tool_use", "id": "b", "name": "Grep", "input": {}}
            ]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "content": "x"}]}
        ]});
        let err = t.request(&body, "m", "s").unwrap_err();
        assert!(
            err.0.contains("1 tool results answer 2 tool calls"),
            "{}",
            err.0
        );
    }

    #[test]
    fn what_gemini_cannot_express_is_refused() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let cases: Vec<(&str, Value)> = vec![
            (
                "no max_tokens",
                json!({"messages": [{"role": "user", "content": "hi"}]}),
            ),
            (
                "a server tool",
                json!({"max_tokens": 1, "tools": [{"type": "web_search_20250305", "name": "web_search"}], "messages": []}),
            ),
            (
                "a tool_use in a user message",
                json!({"max_tokens": 1, "messages": [{"role": "user", "content": [{"type": "tool_use", "id": "a", "name": "Read", "input": {}}]}]}),
            ),
            (
                "a scalar tool schema",
                json!({"max_tokens": 1, "tools": [{"name": "x", "input_schema": {"type": "string"}}], "messages": []}),
            ),
        ];
        for (why, body) in cases {
            assert!(t.request(&body, "m", "s").is_err(), "{why} went through");
        }
    }

    #[test]
    fn the_output_budget_adds_the_thinking_budget() {
        assert_eq!(
            max_output_tokens(
                8_000,
                Some(&json!({"type": "enabled", "budget_tokens": 10_000}))
            ),
            18_000
        );
        assert_eq!(
            max_output_tokens(8_000, Some(&json!({"type": "disabled"}))),
            8_000
        );
        assert_eq!(max_output_tokens(8_000, None), 8_000);
        assert_eq!(
            max_output_tokens(1_000, Some(&json!({"type": "enabled"}))),
            2_024,
            "no budget: half, at least 1,024"
        );
        assert_eq!(thinking_level(1_000), "low");
        assert_eq!(thinking_level(8_192), "medium");
        assert_eq!(thinking_level(40_000), "high");
    }

    #[test]
    fn gemini_2_5_takes_the_budget_itself() {
        let body = request_fixture();
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t.request(&body, "gemini-2.5-flash", "s").unwrap();
        assert_eq!(
            out.get("generationConfig")
                .unwrap()
                .get("thinkingConfig")
                .unwrap(),
            &json!({"thinkingBudget": 10_000, "includeThoughts": true})
        );
    }

    // ---- Schema sanitiser.

    const ALLOWED: &[&str] = &[
        "type",
        "format",
        "title",
        "description",
        "nullable",
        "enum",
        "items",
        "minItems",
        "maxItems",
        "properties",
        "required",
        "minProperties",
        "maxProperties",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "pattern",
        "example",
        "anyOf",
        "propertyOrdering",
    ];

    fn assert_only_allowed(node: &Value, where_: &str) {
        if let Some(object) = node.as_object() {
            for (key, value) in object {
                if key == "properties" {
                    for prop in value.as_object().into_iter().flatten() {
                        assert_only_allowed(prop.1, where_);
                    }
                } else {
                    assert!(
                        ALLOWED.contains(&key.as_str()),
                        "{where_}: {key} survived: {node}"
                    );
                    assert_only_allowed(value, where_);
                }
            }
        } else if let Some(items) = node.as_array() {
            for item in items {
                assert_only_allowed(item, where_);
            }
        }
    }

    fn mcp_schema() -> Value {
        let body = request_fixture();
        body.get("tools").unwrap().as_array().unwrap()[4]
            .get("input_schema")
            .unwrap()
            .clone()
    }

    #[test]
    fn a_schema_with_every_unsupported_keyword_is_reduced_to_googles_fields() {
        let out = sanitise_schema(&mcp_schema()).unwrap();
        assert_only_allowed(&out, "root");
        assert_eq!(out.get("type").unwrap(), "OBJECT");
        let props = out.get("properties").unwrap();
        assert_eq!(
            out.get("required").unwrap(),
            &json!(["root", "mode", "depth"])
        );
        assert_eq!(
            out.get("propertyOrdering").unwrap(),
            &json!(["mode", "root", "limit", "depth", "follow"]),
            "the schema's own order, then the folded members'"
        );
        // $ref resolved inline; the recursive child ends the cycle.
        let root = props.get("root").unwrap();
        assert_eq!(root.get("type").unwrap(), "OBJECT");
        assert_eq!(root.get("description").unwrap(), "Where to start.");
        let entry = root.get("properties").unwrap().get("name").unwrap();
        assert_eq!(entry.get("type").unwrap(), "STRING");
        assert_eq!(
            entry.get("description").unwrap(),
            NO_DESCRIPTION,
            "a missing description gets one"
        );
        let child = root.get("properties").unwrap().get("children").unwrap();
        assert_eq!(
            child.get("items").unwrap(),
            &json!({"description": NO_DESCRIPTION})
        );
        // oneOf -> anyOf; const -> a one-value enum.
        let mode = props.get("mode").unwrap();
        assert_eq!(mode.get("anyOf").unwrap().as_array().unwrap().len(), 2);
        assert_eq!(
            mode.get("anyOf").unwrap().as_array().unwrap()[1]
                .get("enum")
                .unwrap(),
            &json!(["exact"])
        );
        // A type array: the type plus nullable; exclusiveMinimum, multipleOf and readOnly gone.
        let limit = props.get("limit").unwrap();
        assert_eq!(limit.get("type").unwrap(), "INTEGER");
        assert_eq!(limit.get("nullable").unwrap(), &json!(true));
        // A type array with two types: an anyOf of items.
        let tags = props.get("tags").unwrap();
        assert_eq!(tags.get("type").unwrap(), "ARRAY");
        assert_eq!(
            tags.get("items")
                .unwrap()
                .get("anyOf")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // additionalProperties gone; an unknown format gone; a known one kept.
        let filter = props.get("filter").unwrap();
        assert!(filter.get("additionalProperties").is_none());
        assert!(
            filter
                .get("properties")
                .unwrap()
                .get("mime")
                .unwrap()
                .get("format")
                .is_none()
        );
        assert_eq!(
            props.get("when").unwrap().get("format").unwrap(),
            "date-time"
        );
        // allOf of objects folds in.
        let depth = props.get("depth").unwrap();
        assert_eq!(depth.get("maximum").unwrap(), &json!(10));
        assert_eq!(props.get("follow").unwrap().get("type").unwrap(), "BOOLEAN");
        assert!(props.get("if").is_none());
    }

    #[test]
    fn a_ref_outside_the_schema_is_refused() {
        let schema = json!({"type": "object", "properties": {"x": {"$ref": "https://example.com/schema.json#/X"}}});
        assert!(
            sanitise_schema(&schema)
                .unwrap_err()
                .0
                .contains("outside the schema")
        );
        let missing = json!({"type": "object", "properties": {"x": {"$ref": "#/$defs/Nope"}}});
        assert!(
            sanitise_schema(&missing)
                .unwrap_err()
                .0
                .contains("not in the schema")
        );
    }

    // ---- Replies.

    #[test]
    fn a_plain_reply_is_an_anthropic_message() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let reply = t
            .response(
                &testkit::parse(include_str!("fixtures/gemini_plain.json")),
                "s",
            )
            .unwrap();
        assert_eq!(reply.get("id").unwrap(), "msg_resp_plain");
        assert_eq!(reply.get("model").unwrap(), "gemini-3-pro-preview");
        assert_eq!(reply.get("role").unwrap(), "assistant");
        assert_eq!(
            reply.get("content").unwrap(),
            &json!([{"type": "text", "text": "The router picks in router.rs:41."}])
        );
        assert_eq!(reply.get("stop_reason").unwrap(), "end_turn");
        assert_eq!(
            reply.get("usage").unwrap(),
            &json!({"input_tokens": 200, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 1000, "output_tokens": 90})
        );
    }

    #[test]
    fn a_thought_part_gives_the_client_nothing() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let reply = t
            .response(
                &testkit::parse(include_str!("fixtures/gemini_thinking.json")),
                "s",
            )
            .unwrap();
        assert_eq!(
            reply.get("content").unwrap(),
            &json!([{"type": "text", "text": "Done."}])
        );
        assert_eq!(
            reply.get("usage").unwrap().get("output_tokens").unwrap(),
            &json!(50)
        );
    }

    #[test]
    fn parallel_calls_become_tool_use_blocks_with_stable_ids() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let reply = t.response(&parallel_reply(), "s").unwrap();
        let again = t.response(&parallel_reply(), "s").unwrap();
        assert_eq!(reply, again, "the same reply gives the same ids");
        assert_eq!(reply.get("stop_reason").unwrap(), "tool_use");
        let content = reply.get("content").unwrap().as_array().unwrap();
        assert_eq!(content.len(), 2, "the thought part gives no block: {reply}");
        let a = &content[0];
        assert_eq!(a.get("type").unwrap(), "tool_use");
        let id = s(a, "id").unwrap();
        assert!(id.starts_with("toolu_") && id.len() == 30, "{id}");
        assert_ne!(id, s(&content[1], "id").unwrap());
        assert_eq!(
            a.get("input").unwrap(),
            &json!({"file_path": "src/router.rs", "limit": 40})
        );
        assert_eq!(content[1].get("name").unwrap(), "Grep");
        assert_eq!(
            reply.get("usage").unwrap().get("output_tokens").unwrap(),
            &json!(200),
            "candidates and thoughts"
        );
    }

    #[test]
    fn every_failure_finish_reason_is_an_error_never_end_turn() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let fixture = testkit::parse(include_str!("fixtures/gemini_failures.json"));
        let mut seen = 0;
        for (reason, body) in fixture.get("failures").unwrap().as_object().unwrap() {
            seen += 1;
            let err = match t.response(body, "s") {
                Err(err) => err,
                Ok(reply) => panic!("{reason} became {:?} / {}", reply.get("stop_reason"), reply),
            };
            let needle = match reason.as_str() {
                "promptFeedback.blockReason" => "PROHIBITED_CONTENT",
                other => other,
            };
            assert!(err.0.contains(needle), "{reason}: {}", err.0);
            // The same on a stream: finish reports it, never a message_stop.
            let (frames, end) = streamed(&t, "s", &format!("data: {body}\n\n"));
            let err = end.expect_err("{reason} ended a stream well");
            // A chunk with no candidate is a usage-only chunk: that stream ends without a
            // finish reason.
            let stream_needle = if reason == "empty candidates" {
                "finishReason"
            } else {
                needle
            };
            assert!(err.0.contains(stream_needle), "{reason}: {}", err.0);
            assert!(
                !testkit::text_of(&frames).contains("message_stop"),
                "{reason}"
            );
        }
        assert_eq!(seen, 11);
    }

    #[test]
    fn max_tokens_is_max_tokens() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let fixture = testkit::parse(include_str!("fixtures/gemini_failures.json"));
        let reply = t.response(fixture.get("MAX_TOKENS").unwrap(), "s").unwrap();
        assert_eq!(reply.get("stop_reason").unwrap(), "max_tokens");
        assert_eq!(reply.get("content").unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn gemini_errors_keep_the_status_the_reason_and_the_quota() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let cases = testkit::parse(include_str!("fixtures/gemini_errors.json"));
        for case in cases.as_array().unwrap() {
            let status = u16::try_from(case.get("status").unwrap().as_u64().unwrap()).unwrap();
            let body = case.get("body").unwrap().to_string();
            let out = t.error(status, body.as_bytes());
            let err = out.get("error").unwrap();
            let message = err.get("message").unwrap().as_str().unwrap();
            assert_eq!(out.get("type").unwrap(), "error");
            match case.get("why").unwrap().as_str().unwrap() {
                "invalid key" => {
                    assert_eq!(err.get("type").unwrap(), "invalid_request_error");
                    assert!(
                        message.contains("API_KEY_INVALID")
                            && message.contains("INVALID_ARGUMENT")
                            && message.contains("API key not valid"),
                        "{message}"
                    );
                }
                "blocked key" => {
                    assert_eq!(err.get("type").unwrap(), "permission_error");
                    assert!(message.contains("SERVICE_DISABLED"), "{message}");
                }
                "per minute" => {
                    assert_eq!(err.get("type").unwrap(), "rate_limit_error");
                    assert!(
                        message
                            .contains("quota GenerateRequestsPerMinutePerProjectPerModel-FreeTier"),
                        "{message}"
                    );
                    assert!(message.contains("retry after 13s"), "{message}");
                }
                "per day" => assert!(
                    message.contains(
                        "quota GenerateContentInputTokensPerDayPerProjectPerModel-FreeTier"
                    ),
                    "{message}"
                ),
                "internal" => {
                    assert_eq!(err.get("type").unwrap(), "api_error");
                    assert!(
                        message.contains("INTERNAL") && message.contains("internal error"),
                        "{message}"
                    );
                }
                "overloaded" => assert_eq!(err.get("type").unwrap(), "overloaded_error"),
                "not json" => assert!(message.contains("upstream closed"), "{message}"),
                other => panic!("no assertion for {other}"),
            }
            assert!(
                message.starts_with(&format!("gemini {status}")),
                "{message}"
            );
        }
    }

    #[test]
    fn gemini_errors_with_a_plain_body_still_speak() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let out = t.error(500, b"");
        assert!(
            out.get("error")
                .unwrap()
                .get("message")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("gemini 500")
        );
    }

    #[test]
    fn the_signature_store_round_trips_through_json() {
        let store = MemorySignatures::new();
        store.put("s", "toolu_1", "sig");
        let snapshot = store.snapshot();
        assert_eq!(snapshot, json!({"s": {"toolu_1": "sig"}}));
        let back = MemorySignatures::restore(&snapshot).unwrap();
        assert_eq!(back.get("s", "toolu_1").as_deref(), Some("sig"));
        assert_eq!(back.get("s", "toolu_2"), None);
        assert!(MemorySignatures::restore(&json!([])).is_err());
        assert!(MemorySignatures::restore(&json!({"s": {"a": 1}})).is_err());
    }

    // ---- Streams.

    #[test]
    fn a_text_stream_is_anthropic_sse_from_start_to_stop() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let (frames, end) = streamed(&t, "s", include_str!("fixtures/gemini_stream_text.sse"));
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
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert_eq!(
            events[0].1.get("message").unwrap().get("id").unwrap(),
            "msg_resp_s1"
        );
        assert_eq!(
            events[0]
                .1
                .get("message")
                .unwrap()
                .get("usage")
                .unwrap()
                .get("input_tokens")
                .unwrap(),
            &json!(800)
        );
        let delta = &events[6].1;
        assert_eq!(
            delta.get("delta").unwrap().get("stop_reason").unwrap(),
            "end_turn"
        );
        assert_eq!(
            delta.get("usage").unwrap().get("output_tokens").unwrap(),
            &json!(52),
            "12 candidates + 40 thoughts"
        );
        let text: String = events[2..5]
            .iter()
            .map(|(_, d)| {
                d.get("delta")
                    .unwrap()
                    .get("text")
                    .unwrap()
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(text, "The router picks an account in router.rs:41.");
        assert!(
            testkit::text_of(&frames)
                .ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n")
        );
    }

    #[test]
    fn a_usage_only_chunk_between_calls_closes_nothing() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let wire = include_str!("fixtures/gemini_stream_calls.sse");
        let chunks: Vec<String> = wire
            .split("\n\n")
            .filter(|c| !c.is_empty())
            .map(|c| format!("{c}\n\n"))
            .collect();
        assert_eq!(chunks.len(), 8);
        let mut stream = t.stream("s");
        let mut frames = stream.feed(chunks[0].as_bytes());
        frames.extend(stream.feed(chunks[1].as_bytes()));
        // Chunk 2 carries usage alone: nothing may close, nothing may be emitted.
        let usage_only = stream.feed(chunks[2].as_bytes());
        assert!(usage_only.is_empty(), "{}", testkit::text_of(&usage_only));
        assert!(
            frames.is_empty(),
            "a thought part and a signature part before any call give the client nothing: {}",
            testkit::text_of(&frames)
        );
        frames.extend(stream.feed(chunks[3].as_bytes()));
        let text = testkit::text_of(&frames);
        assert_eq!(
            text.matches("event: content_block_start").count(),
            1,
            "tool 1 is open: {text}"
        );
        assert!(!text.contains("content_block_stop"), "and still open");
        // A signature part of its own after the call, then two usage-only chunks: the
        // tool block stays open and nothing is emitted.
        for chunk in &chunks[4..7] {
            let more = stream.feed(chunk.as_bytes());
            assert!(more.is_empty(), "{}", testkit::text_of(&more));
        }
        assert!(!testkit::text_of(&frames).contains("content_block_stop"));
        frames.extend(stream.feed(chunks[7].as_bytes()));
        frames.extend(stream.finish().unwrap());
        let events = testkit::events(&frames);
        let text = testkit::text_of(&frames);
        assert_eq!(
            text.matches("event: content_block_start").count(),
            2,
            "tool 1, tool 2"
        );
        assert_eq!(
            text.matches("event: content_block_stop").count(),
            2,
            "each closes once"
        );
        assert!(
            !text.contains("\"type\":\"thinking\""),
            "no thinking block reaches the client: {text}"
        );
        assert_eq!(text.matches("event: message_delta").count(), 1);
        assert!(text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
        assert_calls_reported_whole(&events, &t);
    }
    /// The two calls of `gemini_stream_calls.sse` as the client must get them: each one
    /// whole `tool_use` with validated JSON, the final usage, both signatures stored.
    fn assert_calls_reported_whole(events: &[(String, Value)], t: &Gemini) {
        // Each call is one whole tool_use with validated JSON, at indexes 0 and 1.
        let tools: Vec<&Value> = events
            .iter()
            .filter(|(_, d)| {
                d.get("content_block")
                    .is_some_and(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            })
            .map(|(_, d)| d)
            .collect();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].get("index").unwrap(), &json!(0));
        assert_eq!(
            tools[0].get("content_block").unwrap().get("name").unwrap(),
            "Read"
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
                "{\"file_path\":\"src/router.rs\",\"offset\":30,\"limit\":40}",
                "{\"pattern\":\"^fn \"}"
            ]
        );
        let delta = events.iter().rev().nth(1).unwrap();
        assert_eq!(delta.0, "message_delta");
        assert_eq!(
            delta.1.get("delta").unwrap().get("stop_reason").unwrap(),
            "tool_use"
        );
        assert_eq!(
            delta.1.get("usage").unwrap(),
            &json!({"input_tokens": 500, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 100, "output_tokens": 100})
        );
        // Each call's signature is stored under its id; the one that arrived on its own
        // does not replace a signature the call already carried.
        let store = t_signatures(t);
        let id1 = s(tools[0].get("content_block").unwrap(), "id").unwrap();
        let id2 = s(tools[1].get("content_block").unwrap(), "id").unwrap();
        assert_eq!(store.get("s", id1).as_deref(), Some("sig-s2-call-1"));
        assert_eq!(store.get("s", id2).as_deref(), Some("sig-s2-call-2"));
    }

    #[test]
    fn a_signature_in_a_part_of_its_own_is_stored_for_a_call_that_came_without_one() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let wire = concat!(
            "data: {\"responseId\":\"r\",\"candidates\":[{\"content\":{\"parts\":[",
            "{\"functionCall\":{\"name\":\"Grep\",\"args\":{\"pattern\":\"x\"}}}]},\"index\":0}]}\n\n",
            "data: {\"responseId\":\"r\",\"candidates\":[{\"content\":{\"parts\":[{\"thoughtSignature\":\"sig-late\"}]},\"index\":0}]}\n\n",
            "data: {\"responseId\":\"r\",\"candidates\":[{\"finishReason\":\"STOP\",\"index\":0}]}\n\n",
        );
        let (frames, end) = streamed(&t, "s", wire);
        assert_eq!(end.unwrap().len(), 0);
        let events = testkit::events(&frames);
        let tool = events
            .iter()
            .find(|(_, d)| d.get("content_block").is_some())
            .map(|(_, d)| d)
            .unwrap();
        let id = s(tool.get("content_block").unwrap(), "id").unwrap();
        assert_eq!(
            t_signatures(&t).get("s", id).as_deref(),
            Some("sig-late"),
            "the replay of this call carries it"
        );
    }

    fn t_signatures(t: &Gemini) -> &dyn SignatureStore {
        t.signatures.as_ref()
    }

    #[test]
    fn a_stream_that_ends_without_a_finish_reason_is_an_error() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let mut stream = t.stream("s");
        let frames = stream.feed(include_str!("fixtures/gemini_stream_truncated.sse").as_bytes());
        let text = testkit::text_of(&frames);
        assert!(
            text.contains("The ans"),
            "what arrived whole was passed on: {text}"
        );
        assert!(
            !text.contains("wer is"),
            "the event cut by the EOF is not half-delivered: {text}"
        );
        assert!(
            !text.contains("message_stop") && !text.contains("message_delta"),
            "{text}"
        );
        let err = stream.finish().unwrap_err();
        assert!(err.0.contains("finishReason"), "{}", err.0);
    }

    #[test]
    fn a_blocked_prompt_fails_the_stream_with_the_block_reason() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let (frames, end) = streamed(&t, "s", include_str!("fixtures/gemini_stream_blocked.sse"));
        assert_eq!(frames.len(), 0);
        let err = end.unwrap_err();
        assert!(err.0.contains("SAFETY"), "{}", err.0);
    }

    #[test]
    fn the_stream_survives_every_split_and_the_crlf_of_google() {
        let t = translator(Arc::new(MemorySignatures::new()));
        let wire = include_str!("fixtures/gemini_stream_calls.sse").replace("\n\n", "\r\n\r\n");
        let whole = streamed(&t, "s", &wire).0;
        let mut stream = t.stream("s");
        let mut piecewise = Vec::new();
        for cut in 0..wire.len() {
            piecewise.extend(stream.feed(wire.as_bytes().get(cut..cut + 1).unwrap_or(&[])));
        }
        piecewise.extend(stream.finish().unwrap());
        assert_eq!(testkit::text_of(&whole), testkit::text_of(&piecewise));
    }
}
