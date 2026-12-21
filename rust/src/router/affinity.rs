//! Conversation affinity (Node's router/affinity.js): a conversation that
//! was answered somewhere goes back there while its prompt cache lives, since
//! moving it re-pays the whole cached prefix. Bindings are least-recently-used
//! (2,000 at most), slide with every answer, and outlive a restart through
//! `router/affinity.json`, the same compact array Node writes.

use std::path::Path;

use serde_json::{Value, json};

const MAX_ENTRIES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    target: String,
    at_ms: u64,
    ttl_ms: u64,
}

#[derive(Debug)]
pub struct Affinity {
    /// Oldest first; a lookup or a bind moves the entry to the end.
    held: Vec<(String, Entry)>,
    pub enabled: bool,
    pub ttl_ms: u64,
    dirty: bool,
}

impl Default for Affinity {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            enabled: true,
            ttl_ms: 300_000,
            dirty: false,
        }
    }
}

impl Affinity {
    /// Where this conversation was last answered, if its cache still lives.
    pub fn get(&mut self, key: &str, now_ms: u64) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let at = self.held.iter().position(|(k, _)| k == key)?;
        let (k, entry) = self.held.remove(at);
        if now_ms.saturating_sub(entry.at_ms) > entry.ttl_ms {
            self.dirty = true;
            return None;
        }
        let target = entry.target.clone();
        self.held.push((k, entry));
        Some(target)
    }

    /// Remember where it went, for as long as its cache lives (every answer rebinds and slides it).
    pub fn bind(&mut self, key: &str, target: &str, now_ms: u64, lifetime_ms: Option<u64>) {
        if !self.enabled || target.is_empty() {
            return;
        }
        self.held.retain(|(k, _)| k != key);
        let ttl_ms = lifetime_ms.unwrap_or(self.ttl_ms);
        self.held.push((
            key.to_owned(),
            Entry {
                target: target.to_owned(),
                at_ms: now_ms,
                ttl_ms,
            },
        ));
        while self.held.len() > MAX_ENTRIES {
            self.held.remove(0);
        }
        self.dirty = true;
    }

    /// Forget it (every penalty does: the target it was bound to sits out).
    pub fn release(&mut self, key: &str) {
        let before = self.held.len();
        self.held.retain(|(k, _)| k != key);
        self.dirty |= self.held.len() != before;
    }

    /// Bindings a previous router left, the expired dropped (a missing or torn file is empty).
    pub fn load(&mut self, file: &Path, now_ms: u64) -> usize {
        let Ok(text) = std::fs::read_to_string(file) else {
            return 0;
        };
        let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&text) else {
            return 0;
        };
        for pair in entries {
            let (Some(key), Some(value)) = (pair.get(0).and_then(Value::as_str), pair.get(1))
            else {
                continue;
            };
            let Some(target) = value.get("target").and_then(Value::as_str) else {
                continue;
            };
            let at_ms = value.get("at").and_then(Value::as_u64).unwrap_or(0);
            let ttl_ms = value
                .get("ttlMs")
                .and_then(Value::as_u64)
                .unwrap_or(self.ttl_ms);
            if now_ms.saturating_sub(at_ms) <= ttl_ms {
                self.held.push((
                    key.to_owned(),
                    Entry {
                        target: target.to_owned(),
                        at_ms,
                        ttl_ms,
                    },
                ));
            }
        }
        self.held.len()
    }

    /// The bindings as the file holds them (Node's compact array), when they changed since the
    /// last call: taken under the routing lock, written outside it.
    pub fn changed(&mut self) -> Option<String> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let array: Vec<Value> = self
            .held
            .iter()
            .map(|(k, e)| json!([k, { "target": e.target, "at": e.at_ms, "ttlMs": e.ttl_ms}]))
            .collect();
        Some(Value::Array(array).to_string())
    }

    /// Write the bindings when they changed (tmp + rename, 0600), as Node's `save`.
    pub fn save(&mut self, file: &Path) {
        if let Some(text) = self.changed() {
            write(file, &text);
        }
    }
}

/// Write bindings `changed` returned.
pub fn write(file: &Path, text: &str) {
    if let Err(error) = crate::model::store::write_text_atomic(file, text, 0o600) {
        tracing::debug!(%error, "affinity not saved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_conversation_where_its_cache_lives_and_lets_it_go_after() {
        let mut affinity = Affinity::default();
        affinity.bind("k", "roomy", 1_000, None);
        assert_eq!(affinity.get("k", 300_999).as_deref(), Some("roomy"));
        assert_eq!(affinity.get("k", 301_001), None, "past the 5 min cache");
        affinity.bind("long", "glm.chinese", 0, Some(3_600_000));
        assert_eq!(
            affinity.get("long", 3_000_000).as_deref(),
            Some("glm.chinese"),
            "a 1 h cache lives an hour"
        );
        affinity.release("long");
        assert_eq!(affinity.get("long", 1), None);
        affinity.enabled = false;
        affinity.bind("off", "x", 0, None);
        assert_eq!(affinity.get("off", 1), None);
    }

    #[test]
    fn survives_a_restart_in_nodes_file_shape_and_caps_itself() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("router/affinity.json");
        let mut affinity = Affinity::default();
        for i in 0..2_005 {
            affinity.bind(&format!("k{i}"), "t", 10, None);
        }
        affinity.save(&file);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.starts_with(r#"[["k5",{"target":"t","at":10,"ttlMs":300000}]"#),
            "oldest five evicted; Node's compact array"
        );
        let mut reloaded = Affinity::default();
        assert_eq!(reloaded.load(&file, 20), 2_000);
        let mut later = Affinity::default();
        assert_eq!(later.load(&file, 10 + 300_001), 0, "expired on load");
    }
}
