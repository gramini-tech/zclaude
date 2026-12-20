//! The hash that tells whether a synced value changed (engine.js `hashOf`):
//! SHA-256 over the value written with every object's keys in the order
//! JavaScript's `a.localeCompare(b, "en")` gives, which is ICU collation and not
//! byte order (`maxAttempts` sorts before `maxWaitMs`; `_` before digits before
//! letters; `a` before `A`). A different order would hash every stored value
//! differently from the Node machines and push all of them again.
//!
//! The collation here is the CLDR root order for ASCII, taken from Node's own
//! output (rust/goldens/sync-writers.mjs lists the order it was checked
//! against). A character outside ASCII sorts after every ASCII one by code
//! point, which Node does not promise: the keys that reach this hash are field
//! names and profile names, which are ASCII.

use std::cmp::Ordering;

use base64::Engine as _;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use zclaude_core::js::array_index;

/// ASCII from least to greatest at the first level: whitespace, punctuation,
/// symbols, digits, then letters (case is the third level). Controls are
/// ignorable and absent.
const PRIMARY_ORDER: &str =
    "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

fn primary(c: char) -> Option<u32> {
    if c.is_ascii() {
        let lower = c.to_ascii_lowercase();
        return PRIMARY_ORDER
            .find(lower)
            .and_then(|at| u32::try_from(at).ok());
    }
    Some(1000 + u32::from(c))
}

/// `a.localeCompare(b, "en")`.
#[must_use]
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let keys = |s: &str| -> Vec<(u32, bool)> {
        s.chars()
            .filter_map(|c| primary(c).map(|p| (p, c.is_ascii_uppercase())))
            .collect()
    };
    let (ka, kb) = (keys(a), keys(b));
    let first = ka.iter().map(|k| k.0).cmp(kb.iter().map(|k| k.0));
    first.then_with(|| ka.iter().map(|k| k.1).cmp(kb.iter().map(|k| k.1)))
}

/// The value as `canonical` in engine.js builds it: keys sorted, `undefined` as null.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| locale_compare(a, b));
            // JavaScript lists integer-like keys first, ascending, whatever order they were set in.
            let (mut indexes, rest): (Vec<_>, Vec<_>) =
                keys.into_iter().partition(|k| array_index(k).is_some());
            indexes.sort_by_key(|k| array_index(k));
            let mut out = Map::new();
            for key in indexes.into_iter().chain(rest) {
                if let Some(v) = map.get(key) {
                    out.insert(key.clone(), canonical(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// base64url (no padding) of the SHA-256 of the value's canonical JSON.
#[must_use]
pub fn hash_of(value: &Value) -> String {
    let text = serde_json::to_string(&canonical(value)).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

#[cfg(test)]
mod collate_tests;
