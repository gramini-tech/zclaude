//! `renew.json`: what the renewal job did last time and which profiles it has
//! given up on (Node's renew/state.js). A profile whose refresh lineage the
//! server declared dead is not retried on a timer: the answer will not change
//! and hammering an auth endpoint on a schedule is how an account gets
//! flagged. It is recorded with a fingerprint of the token that died, so
//! signing that profile in again clears the quarantine by itself.

use crate::model::paths::{self, Home};
use crate::model::store::{self, Read};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// A stable, non-reversible mark for a token, so state carries no secret.
#[must_use]
pub fn fingerprint(token: &str) -> Option<String> {
    (!token.is_empty()).then(|| {
        paths::hex(
            Sha256::digest(token.as_bytes())
                .get(..8)
                .unwrap_or_default(),
        )
    })
}

/// The state file's content. Maps are kept as read: Node rewrites only the
/// four fields it knows, in this order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenewState {
    pub last_run: Option<String>,
    /// Profile to `{state, at}`.
    pub results: Map<String, Value>,
    /// Profile to `{fingerprint, at, detail}`.
    pub quarantined: Map<String, Value>,
    /// Whether the account rotates refresh tokens; `None` until a renewal showed it.
    pub rotates: Option<bool>,
}

impl RenewState {
    #[must_use]
    pub fn read(home: &Home) -> Self {
        match store::read_json(&home.root().join("renew.json")) {
            Read::Json(value) => Self::from_value(&value),
            _ => Self::default(),
        }
    }

    /// The four fields Node keeps, from a state as written or handed in; anything else is dropped.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let object = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        Self {
            last_run: value
                .get("lastRun")
                .and_then(Value::as_str)
                .map(str::to_owned),
            results: object("results"),
            quarantined: object("quarantined"),
            rotates: value.get("rotates").and_then(Value::as_bool),
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "lastRun": self.last_run,
            "results": self.results,
            "quarantined": self.quarantined,
            "rotates": self.rotates,
        })
    }

    pub fn write(&self, home: &Home) -> std::io::Result<()> {
        store::write_json_atomic(&home.root().join("renew.json"), &self.to_value(), 0o600)
    }

    /// Whether this profile is quarantined for the token it holds now. A
    /// different token means a new sign-in, so the quarantine no longer applies.
    #[must_use]
    pub fn is_quarantined(&self, name: &str, fingerprint: Option<&str>) -> bool {
        self.quarantined
            .get(name)
            .and_then(|entry| entry.get("fingerprint"))
            .and_then(Value::as_str)
            .is_some_and(|held| Some(held) == fingerprint)
    }

    /// Forget a profile entirely: it was deleted, or it was signed in again.
    #[must_use]
    pub fn without_profile(mut self, name: &str) -> Self {
        self.results.shift_remove(name);
        self.quarantined.shift_remove(name);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_what_node_wrote_byte_for_byte() {
        let node = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.json"
        ));
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(dir.path().join("renew.json"), node).unwrap();
        let state = RenewState::read(&home);
        assert_eq!(state.last_run.as_deref(), Some("2026-12-20T09:00:00.000Z"));
        assert_eq!(state.rotates, Some(true));
        state.write(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("renew.json")).unwrap(),
            node
        );
    }

    #[test]
    fn a_missing_or_torn_file_is_an_empty_state_and_unknown_keys_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert_eq!(RenewState::read(&home), RenewState::default());
        std::fs::write(dir.path().join("renew.json"), "{\"lastRun\":").unwrap();
        assert_eq!(RenewState::read(&home), RenewState::default());
        std::fs::write(
            dir.path().join("renew.json"),
            r#"{"lastRun":"x","extra":1,"rotates":"yes"}"#,
        )
        .unwrap();
        let state = RenewState::read(&home);
        assert_eq!(state.rotates, None);
        assert!(state.to_value().get("extra").is_none());
    }

    #[test]
    fn a_quarantine_holds_for_one_token_only() {
        let mut state = RenewState::default();
        state.quarantined.insert(
            "work".into(),
            json!({"fingerprint": "abc", "at": "t", "detail": null}),
        );
        assert!(state.is_quarantined("work", Some("abc")));
        assert!(
            !state.is_quarantined("work", Some("def")),
            "a new sign-in clears it"
        );
        assert!(!state.is_quarantined("other", Some("abc")));
        let cleared = state.without_profile("work");
        assert_eq!(cleared.quarantined.len(), 0);
    }

    #[test]
    fn fingerprints_are_the_first_sixteen_hex_of_sha256() {
        assert_eq!(fingerprint("r").as_deref(), Some("454349e422f05297"));
        assert_eq!(fingerprint(""), None);
    }
}
