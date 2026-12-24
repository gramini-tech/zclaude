//! A request body as the router holds it: the client's bytes, what routing needs of them, and the
//! whole tree only for what needs the whole.
//!
//! Claude Code sends the conversation again with every call, megabytes of it, and a Claude account
//! is sent those bytes as they came. Routing asks a dozen small things of them, so [`Body::read`]
//! takes one pass over the bytes that keeps those and skips the rest. Building a tree of them (a
//! block per string, tens of thousands) is left to a target that reshapes the conversation, asked
//! for with [`Body::tree`] and built once.
//!
//! [`Edits`] changes a few top-level fields by putting the new value where the old one was in the
//! bytes, so what the client sent is otherwise what goes out, to the byte.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_json::value::RawValue;

use super::origin::{self, Origin};

/// A JSON body, read once. See the module.
#[derive(Debug)]
pub struct Body {
    raw: Bytes,
    pub shape: Shape,
    tree: OnceLock<Option<Arc<Value>>>,
}

/// What routing needs of a request body. A field of another type than the API's reads as absent,
/// and of a field given twice the last counts, as in the tree.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Shape {
    pub model: String,
    pub max_tokens: u64,
    /// The system prompt: its string, or its blocks' texts joined by newlines.
    pub system: String,
    /// How many tools the request declares, named or not.
    pub tools: usize,
    pub tool_names: Vec<String>,
    /// Every text of the first user turn, in order; `None` when it has no user turn.
    pub first_user: Option<Vec<String>>,
    /// `metadata.user_id`.
    pub user_id: Option<String>,
    /// The body has a `safeguards` field, whatever is in it.
    pub safeguards: bool,
    /// A block at any depth of `system`, `tools` or `messages` asks for a one-hour cache.
    pub hour_cache: bool,
    /// A message holds a block that Anthropic would refuse, not having written it.
    pub foreign: bool,
    /// How many fields it has; `None` when it is no object.
    fields: Option<usize>,
    model_at: Option<Range<usize>>,
    thinking_at: Option<Range<usize>>,
}

impl Body {
    /// `raw` read as JSON; `None` when it is not.
    #[must_use]
    pub fn read(raw: Bytes) -> Option<Self> {
        let mut shape = Shape::default();
        let mut reader = serde_json::Deserializer::from_slice(&raw);
        Top {
            shape: &mut shape,
            base: raw.as_ptr() as usize,
        }
        .deserialize(&mut reader)
        .ok()?;
        reader.end().ok()?;
        Some(Self {
            raw,
            shape,
            tree: OnceLock::new(),
        })
    }

    #[must_use]
    pub fn raw(&self) -> &Bytes {
        &self.raw
    }

    /// The whole body as a tree, built on first asking. `None` for the rare body one pass can skip
    /// through and a tree cannot hold (a number past a double, half a surrogate pair).
    #[must_use]
    pub fn tree(&self) -> Option<&Value> {
        self.shared_tree().map(Arc::as_ref)
    }

    #[must_use]
    pub fn shared_tree(&self) -> Option<&Arc<Value>> {
        self.tree
            .get_or_init(|| serde_json::from_slice(&self.raw).ok().map(Arc::new))
            .as_ref()
    }

    /// The `thinking` field, parsed.
    #[must_use]
    pub fn thinking(&self) -> Option<Value> {
        let at = self.shape.thinking_at.clone()?;
        serde_json::from_slice(self.raw.get(at)?).ok()
    }

    /// Where `messages` is. Read again for it: only a rare edit asks.
    fn messages_at(&self) -> Option<Range<usize>> {
        #[derive(Deserialize)]
        struct Messages<'a> {
            #[serde(borrow)]
            messages: &'a RawValue,
        }
        let found: Messages<'_> = serde_json::from_slice(&self.raw).ok()?;
        let text = found.messages.get();
        let start = text.as_ptr() as usize - self.raw.as_ptr() as usize;
        Some(start..start + text.len())
    }

    #[must_use]
    pub fn messages(&self) -> Option<Value> {
        serde_json::from_slice(self.raw.get(self.messages_at()?)?).ok()
    }

    #[must_use]
    pub fn is_object(&self) -> bool {
        self.shape.fields.is_some()
    }
}

#[cfg(test)]
impl From<&Value> for Body {
    fn from(value: &Value) -> Self {
        Self::read(Bytes::from(value.to_string())).expect("a value prints as JSON")
    }
}

/// A top-level field a driver may set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Model,
    Thinking,
    Messages,
}

impl Field {
    fn name(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Thinking => "thinking",
            Self::Messages => "messages",
        }
    }
}

/// Top-level fields to set: one the body has keeps its place, a new one goes last.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Edits {
    set: Vec<(Field, Value)>,
}

impl Edits {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, field: Field, value: Value) {
        self.set.retain(|(f, _)| *f != field);
        self.set.push((field, value));
    }

    #[must_use]
    pub fn get(&self, field: Field) -> Option<&Value> {
        self.set.iter().find(|(f, _)| *f == field).map(|(_, v)| v)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// The body's bytes with the edits in them: the client's own buffer when there are none, or
    /// when the body is not an object.
    #[must_use]
    pub fn apply(&self, body: &Body) -> Bytes {
        let raw = &body.raw;
        let Some(end) = raw.iter().rposition(|b| *b == b'}') else {
            return raw.clone();
        };
        if self.is_empty() || !body.is_object() {
            return raw.clone();
        }
        let mut fields = body.shape.fields.unwrap_or(0);
        let mut cuts: Vec<(Range<usize>, String)> = self
            .set
            .iter()
            .map(|(field, value)| {
                let at = match field {
                    Field::Model => body.shape.model_at.clone(),
                    Field::Thinking => body.shape.thinking_at.clone(),
                    Field::Messages => body.messages_at(),
                };
                at.map_or_else(
                    || {
                        let comma = if fields == 0 { "" } else { "," };
                        fields += 1;
                        (end..end, format!("{comma}\"{}\":{value}", field.name()))
                    },
                    |at| (at, value.to_string()),
                )
            })
            .collect();
        // Stable: fields added at the end stay in the order they were set.
        cuts.sort_by_key(|(at, _)| at.start);
        let added: usize = cuts.iter().map(|(_, text)| text.len()).sum();
        let mut out = Vec::with_capacity(raw.len() + added);
        let mut from = 0;
        for (at, text) in &cuts {
            out.extend_from_slice(raw.get(from..at.start).unwrap_or_default());
            out.extend_from_slice(text.as_bytes());
            from = at.end;
        }
        out.extend_from_slice(raw.get(from..).unwrap_or_default());
        Bytes::from(out)
    }
}

/// Visitor methods for every JSON type a reader does not look for: read past, the value `$other`.
macro_rules! otherwise {
    ($other:expr; $($kind:ident)*) => { $(otherwise!(@$kind $other);)* };
    (@scalars $other:expr) => {
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> { Ok($other) }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> { Ok($other) }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> { Ok($other) }
        fn visit_unit<E>(self) -> Result<Self::Value, E> { Ok($other) }
    };
    (@number $other:expr) => {
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> { Ok($other) }
    };
    (@string $other:expr) => {
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> { Ok($other) }
    };
    (@seq $other:expr) => {
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
    (@map $other:expr) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
}

macro_rules! expecting_json {
    () => {
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON")
        }
    };
}

/// An object's key, borrowed from the bytes unless it is written with escapes.
struct Key<'de>(Cow<'de, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        struct Reads;
        impl<'de> Visitor<'de> for Reads {
            type Value = Key<'de>;
            expecting_json!();
            fn visit_borrowed_str<E>(self, key: &'de str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Borrowed(key)))
            }
            fn visit_str<E>(self, key: &str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(key.to_owned())))
            }
        }
        reader.deserialize_str(Reads)
    }
}

/// A string, or `None` for any other type.
struct Text(Option<String>);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        struct Reads;
        impl<'de> Visitor<'de> for Reads {
            type Value = Text;
            expecting_json!();
            fn visit_str<E>(self, text: &str) -> Result<Text, E> {
                Ok(Text(Some(text.to_owned())))
            }
            otherwise!(Text(None); scalars number seq map);
        }
        reader.deserialize_any(Reads)
    }
}

/// A whole number from 0, or `None`.
struct Count(Option<u64>);

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        struct Reads;
        impl<'de> Visitor<'de> for Reads {
            type Value = Count;
            expecting_json!();
            fn visit_u64<E>(self, n: u64) -> Result<Count, E> {
                Ok(Count(Some(n)))
            }
            otherwise!(Count(None); scalars string seq map);
        }
        reader.deserialize_any(Reads)
    }
}

/// Whether a string is as `.0` says, without a copy of it; anything else is not.
struct Holds(fn(&str) -> bool);

impl<'de> DeserializeSeed<'de> for Holds {
    type Value = bool;
    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<bool, D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Holds {
    type Value = bool;
    expecting_json!();
    fn visit_str<E>(self, text: &str) -> Result<bool, E> {
        Ok((self.0)(text))
    }
    otherwise!(false; scalars number seq map);
}

/// The string field `.0` of an object, or `None`.
struct Member(&'static str);

impl<'de> DeserializeSeed<'de> for Member {
    type Value = Option<String>;
    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<Self::Value, D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Member {
    type Value = Option<String>;
    expecting_json!();
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = None;
        while let Some(Key(key)) = map.next_key()? {
            if key == self.0 {
                found = map.next_value::<Text>()?.0;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(found)
    }
    otherwise!(None; scalars number string seq);
}

/// One element of `system`, `tools` or `messages`, or a content block: they share the fields read.
#[derive(Debug, Default)]
struct Block {
    role: Option<String>,
    kind: Option<String>,
    name: Option<String>,
    text: Option<String>,
    /// `content` as a string.
    said: Option<String>,
    /// `content` as blocks, kept when texts are.
    blocks: Option<Vec<Block>>,
    hour: bool,
    /// One that Anthropic did not write is in it, or is it.
    foreign: bool,
}

impl Block {
    /// The texts of a user turn: its string, or each text block's.
    fn texts(self) -> Vec<String> {
        match (self.said, self.blocks) {
            (Some(text), _) => vec![text],
            (None, Some(blocks)) => blocks
                .into_iter()
                .filter(|b| b.kind.as_deref() == Some("text"))
                .filter_map(|b| b.text)
                .collect(),
            (None, None) => Vec::new(),
        }
    }
}

/// Reads a [`Block`]; its texts and nested blocks only when `keep`.
#[derive(Clone, Copy)]
struct ReadsBlock {
    keep: bool,
}

impl<'de> DeserializeSeed<'de> for ReadsBlock {
    type Value = Block;
    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<Block, D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ReadsBlock {
    type Value = Block;
    expecting_json!();
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Block, A::Error> {
        let mut block = Block::default();
        let (mut own, mut nested) = (false, false);
        let mut origin = Origin::default();
        while let Some(Key(key)) = map.next_key()? {
            match &*key {
                "cache_control" => {
                    own = map.next_value_seed(Member("ttl"))?.as_deref() == Some("1h");
                }
                "content" => {
                    let content = map.next_value_seed(ReadsList {
                        keep: self.keep,
                        until_user: false,
                    })?;
                    nested = content.hour;
                    block.foreign = content.foreign;
                    block.said = content.text;
                    block.blocks = content.blocks;
                }
                "role" if self.keep => block.role = map.next_value::<Text>()?.0,
                "type" => {
                    let kind = map.next_value::<Text>()?.0;
                    origin.set_kind(kind.as_deref().unwrap_or_default());
                    block.kind = kind.filter(|_| self.keep);
                }
                "signature" => origin.signed = map.next_value_seed(Holds(origin::is_signature))?,
                "id" | "tool_use_id" => {
                    origin.mcp = map.next_value_seed(Holds(origin::is_mcp_call))?;
                }
                "text" if self.keep => block.text = map.next_value::<Text>()?.0,
                "name" if self.keep => block.name = map.next_value::<Text>()?.0,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        block.hour = own || nested;
        block.foreign |= origin.is_foreign();
        Ok(block)
    }
    otherwise!(Block::default(); scalars number string seq);
}

/// A field that holds a string or a list of blocks.
#[derive(Default)]
struct List {
    text: Option<String>,
    blocks: Option<Vec<Block>>,
    hour: bool,
    foreign: bool,
}

/// Reads a [`List`]: every block when `keep`, or with `until_user` only the first user turn, the
/// turns after it skipped through (all but their cache marks), which is nearly all of a body.
#[derive(Clone, Copy)]
struct ReadsList {
    keep: bool,
    until_user: bool,
}

impl<'de> DeserializeSeed<'de> for ReadsList {
    type Value = List;
    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<List, D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ReadsList {
    type Value = List;
    expecting_json!();
    fn visit_str<E>(self, text: &str) -> Result<List, E> {
        Ok(List {
            text: self.keep.then(|| text.to_owned()),
            ..List::default()
        })
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<List, A::Error> {
        let mut list = List {
            blocks: self.keep.then(Vec::new),
            ..List::default()
        };
        let mut keep = self.keep;
        while let Some(block) = seq.next_element_seed(ReadsBlock { keep })? {
            list.hour |= block.hour;
            list.foreign |= block.foreign;
            if !keep {
                continue;
            }
            let users = block.role.as_deref() == Some("user");
            if let Some(blocks) = list.blocks.as_mut().filter(|_| !self.until_user || users) {
                blocks.push(block);
            }
            keep = !(self.until_user && users);
        }
        Ok(list)
    }
    otherwise!(List::default(); scalars number map);
}

/// Reads the body's top level into a [`Shape`].
struct Top<'s> {
    shape: &'s mut Shape,
    /// Where the bytes start, to tell where in them a value lies.
    base: usize,
}

impl Top<'_> {
    fn place(&self, value: &RawValue) -> Range<usize> {
        let start = value.get().as_ptr() as usize - self.base;
        start..start + value.get().len()
    }
}

impl<'de> DeserializeSeed<'de> for Top<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<(), D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Top<'_> {
    type Value = ();
    expecting_json!();
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        const KEEP: ReadsList = ReadsList {
            keep: true,
            until_user: false,
        };
        let (mut system, mut tools, mut messages) = (false, false, false);
        let mut fields = 0;
        while let Some(Key(key)) = map.next_key()? {
            fields += 1;
            match &*key {
                "model" => {
                    let raw: &RawValue = map.next_value()?;
                    self.shape.model_at = Some(self.place(raw));
                    self.shape.model = serde_json::from_str::<Text>(raw.get())
                        .ok()
                        .and_then(|t| t.0)
                        .unwrap_or_default();
                }
                "thinking" => {
                    let raw: &RawValue = map.next_value()?;
                    self.shape.thinking_at = Some(self.place(raw));
                }
                "max_tokens" => self.shape.max_tokens = map.next_value::<Count>()?.0.unwrap_or(0),
                "system" => {
                    let list = map.next_value_seed(KEEP)?;
                    system = list.hour;
                    let blocks = list.blocks.unwrap_or_default();
                    self.shape.system = list.text.unwrap_or_else(|| {
                        let texts: Vec<String> = blocks
                            .into_iter()
                            .map(|b| b.text.unwrap_or_default())
                            .collect();
                        texts.join("\n")
                    });
                }
                "tools" => {
                    let list = map.next_value_seed(KEEP)?;
                    tools = list.hour;
                    let blocks = list.blocks.unwrap_or_default();
                    self.shape.tools = blocks.len();
                    self.shape.tool_names = blocks
                        .into_iter()
                        .filter_map(|b| b.name)
                        .filter(|name| !name.is_empty())
                        .collect();
                }
                "messages" => {
                    let list = map.next_value_seed(ReadsList {
                        keep: true,
                        until_user: true,
                    })?;
                    messages = list.hour;
                    self.shape.foreign = list.foreign;
                    self.shape.first_user = list
                        .blocks
                        .and_then(|turns| turns.into_iter().next())
                        .map(Block::texts);
                }
                "metadata" => self.shape.user_id = map.next_value_seed(Member("user_id"))?,
                "safeguards" => {
                    self.shape.safeguards = true;
                    map.next_value::<IgnoredAny>()?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        self.shape.fields = Some(fields);
        self.shape.hour_cache = system || tools || messages;
        Ok(())
    }
    otherwise!((); scalars number string seq);
}

#[cfg(test)]
#[path = "body_tests.rs"]
mod tests;
