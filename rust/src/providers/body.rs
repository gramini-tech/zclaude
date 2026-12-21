//! A request body edited without copying it.
//!
//! A body the router reads is held three ways: the client's bytes, the parsed [`Value`] that
//! selection, the drivers and the ledger share, and, for a body a driver changes, the bytes it
//! sends. [`Edits`] is how a driver changes a few top-level fields of a large body: it
//! writes the parsed body straight to the outgoing bytes with the edited fields substituted,
//! so no second tree is built (a `Value` clone of a 500 KB conversation costs more than the
//! send). A driver that changes nothing sends the client's own bytes (`Bytes` clones share
//! their buffer), which is the case for Anthropic passthrough.

use bytes::Bytes;
use serde::Serialize;
use serde::ser::SerializeMap;
use serde_json::Value;

/// Top-level fields to set (an existing key keeps its position, a new one goes last), in the
/// order given.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Edits {
    set: Vec<(&'static str, Value)>,
}

impl Edits {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: &'static str, value: Value) {
        match self.set.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.set.push((key, value)),
        }
    }

    /// What the body's field `key` will be: the edit, if there is one.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.set.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// The body with the edits applied, written once. `None` when `base` is not an object.
    /// `size_hint` (the client's byte length) sizes the buffer so it is not regrown.
    #[must_use]
    pub fn render(&self, base: &Value, size_hint: usize) -> Option<Bytes> {
        let fields = base.as_object()?;
        let mut out = Vec::with_capacity(size_hint + 512);
        serde_json::to_writer(
            &mut out,
            &Overlay {
                fields,
                edits: self,
            },
        )
        .ok()?;
        Some(Bytes::from(out))
    }
}

/// The body's fields, borrowed, with the edits over them.
struct Overlay<'a> {
    fields: &'a serde_json::Map<String, Value>,
    edits: &'a Edits,
}

impl Serialize for Overlay<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in self.fields {
            map.serialize_entry(key, self.edits.get(key).unwrap_or(value))?;
        }
        for (key, value) in &self.edits.set {
            if !self.fields.contains_key(*key) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_edited_field_keeps_its_place_a_new_one_goes_last_and_the_rest_is_untouched() {
        let base =
            json!({"model": "a", "messages": [{"role": "user", "content": "x"}], "stream": true});
        let mut edits = Edits::new();
        edits.set("model", json!("b"));
        edits.set("thinking", json!({"type": "adaptive"}));
        let bytes = edits.render(&base, 0).unwrap();
        let mut expected = base.clone();
        expected["model"] = json!("b");
        expected["thinking"] = json!({"type": "adaptive"});
        assert_eq!(
            bytes,
            Bytes::from(expected.to_string()),
            "byte for byte what a clone and an insert give"
        );
    }

    #[test]
    fn a_body_that_is_not_an_object_renders_nothing() {
        assert!(Edits::new().render(&json!([1]), 0).is_none());
    }
}
