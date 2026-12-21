//! This machine's sync record, `sync/state.json` (src/sync/engine.js
//! `readSyncState` / `updateSyncState`). Node rebuilds the object from its known
//! fields on every write, so a field added here would be erased by the next Node
//! write: nothing is added.

use std::path::PathBuf;

use crate::model::paths::Home;
use crate::model::store::{self, Read};
use serde_json::{Map, Value, json};

use crate::sync::crypto::random_uuid;
use crate::sync::journal::Stamp;

/// The directory of sync's own files.
#[must_use]
pub fn sync_dir(home: &Home) -> PathBuf {
    home.root().join("sync")
}

#[must_use]
pub fn state_path(home: &Home) -> PathBuf {
    sync_dir(home).join("state.json")
}

/// This machine's own journal, kept encrypted as uploaded.
#[must_use]
pub fn own_journal_path(home: &Home) -> PathBuf {
    sync_dir(home).join("journal.json")
}

/// The directory lock of one round.
#[must_use]
pub fn lock_path(home: &Home) -> PathBuf {
    sync_dir(home).join("lock")
}

/// Where the watch is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsmState {
    Off,
    Idle,
    Syncing,
    Waiting,
    SignedOut,
}

impl FsmState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Syncing => "syncing",
            Self::Waiting => "waiting",
            Self::SignedOut => "signed_out",
        }
    }

    /// An unknown word reads as off, as Node's `fsmOf` does.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "idle" => Self::Idle,
            "syncing" => Self::Syncing,
            "waiting" => Self::Waiting,
            "signed_out" => Self::SignedOut,
            _ => Self::Off,
        }
    }

    /// Whether this state runs rounds.
    #[must_use]
    pub const fn runs(self) -> bool {
        matches!(self, Self::Idle | Self::Syncing | Self::Waiting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fsm {
    pub state: FsmState,
    pub failures: i64,
    pub retry_at: Option<i64>,
    pub rejected: i64,
}

impl Fsm {
    #[must_use]
    pub const fn fresh() -> Self {
        Self {
            state: FsmState::Off,
            failures: 0,
            retry_at: None,
            rejected: 0,
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "state": self.state.as_str(),
            "failures": self.failures,
            "retryAt": self.retry_at,
            "rejected": self.rejected,
        })
    }

    fn from_value(value: Option<&Value>) -> Self {
        let int = |name: &str| {
            value
                .and_then(|v| v.get(name))
                .and_then(crate::model::js::number)
                .filter(|n| n.is_finite())
                .map_or(0, |n| {
                    #[allow(clippy::cast_possible_truncation)]
                    let whole = n as i64;
                    whole
                })
        };
        Self {
            state: FsmState::parse(
                value
                    .and_then(|v| v.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("off"),
            ),
            failures: int("failures"),
            retry_at: value.and_then(|v| v.get("retryAt")).and_then(Value::as_i64),
            rejected: int("rejected"),
        }
    }
}

/// What this machine last agreed for a key: the stamp it agreed at and the hash of the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    pub h: Value,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncState {
    pub machine: String,
    pub label: String,
    pub email: Option<String>,
    pub session: Option<String>,
    pub fsm: Fsm,
    pub page_token: Option<String>,
    pub clock: Option<Stamp>,
    /// Key to what was agreed, in the order Node wrote them.
    pub applied: Vec<(String, Agreed)>,
    pub last_sync: Option<String>,
    pub last_error: Option<String>,
    pub fingerprint: Option<String>,
    pub pending: Vec<Value>,
    pub devices: Vec<Value>,
}

impl SyncState {
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.fsm.state.runs()
    }

    #[must_use]
    pub fn agreed(&self, key: &str) -> Option<&Agreed> {
        self.applied.iter().find(|(k, _)| k == key).map(|(_, a)| a)
    }

    pub fn set_agreed(&mut self, key: &str, agreed: Agreed) {
        match self.applied.iter_mut().find(|(k, _)| k == key) {
            Some((_, held)) => *held = agreed,
            None => self.applied.push((key.to_owned(), agreed)),
        }
    }

    /// Everything but the machine's identity and label forgotten: what `sync off` leaves.
    pub fn reset(&mut self, machine: String) {
        *self = Self {
            machine,
            label: self.label.clone(),
            email: None,
            session: None,
            fsm: Fsm::fresh(),
            page_token: None,
            clock: None,
            applied: Vec::new(),
            last_sync: None,
            last_error: None,
            fingerprint: None,
            pending: Vec::new(),
            devices: self.devices.clone(),
        };
    }

    fn to_value(&self) -> Value {
        let mut applied = Map::new();
        for (key, agreed) in &self.applied {
            applied.insert(key.clone(), json!({ "h": agreed.h, "hash": agreed.hash }));
        }
        json!({
            "machine": self.machine,
            "label": self.label,
            "email": self.email,
            "session": self.session,
            "fsm": self.fsm.to_value(),
            "pageToken": self.page_token,
            "clock": self.clock.as_ref().map(Stamp::to_value),
            "applied": applied,
            "lastSync": self.last_sync,
            "lastError": self.last_error,
            "fingerprint": self.fingerprint,
            "pending": self.pending,
            "devices": self.devices,
        })
    }

    fn from_value(stored: &Value, machine: String, default_label: &str) -> Self {
        let text = |name: &str| stored.get(name).and_then(Value::as_str).map(str::to_owned);
        let list = |name: &str| {
            stored
                .get(name)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        let applied = stored
            .get("applied")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .map(|(key, entry)| {
                        let agreed = Agreed {
                            h: entry.get("h").cloned().unwrap_or(Value::Null),
                            hash: entry
                                .get("hash")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        };
                        (key.clone(), agreed)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            machine,
            label: text("label").unwrap_or_else(|| default_label.to_owned()),
            email: text("email"),
            session: text("session"),
            fsm: Fsm::from_value(stored.get("fsm")),
            page_token: text("pageToken"),
            clock: stored.get("clock").and_then(Stamp::from_value),
            applied,
            last_sync: text("lastSync"),
            last_error: text("lastError"),
            fingerprint: text("fingerprint"),
            pending: list("pending"),
            devices: list("devices"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Crypto(#[from] crate::sync::crypto::CryptoError),
}

fn write_value(home: &Home, value: &Value) -> Result<(), StateError> {
    let path = state_path(home);
    store::write_json_atomic(&path, value, 0o600)
        .map_err(|source| StateError::Write { path, source })
}

/// The record. A machine without an id gets one, written at once, so every
/// later reader publishes the same id (19 Dec 2026: an id minted per read
/// had `sync on` publish one id and save another).
pub fn read(home: &Home, default_label: &str) -> Result<SyncState, StateError> {
    let mut stored = match store::read_json(&state_path(home)) {
        Read::Json(value) if value.is_object() => value,
        _ => json!({}),
    };
    let machine = if let Some(id) = stored.get("machine").and_then(Value::as_str) {
        id.to_owned()
    } else {
        let id = random_uuid()?;
        if let Some(map) = stored.as_object_mut() {
            map.insert("machine".to_owned(), Value::String(id.clone()));
        }
        write_value(home, &stored)?;
        id
    };
    Ok(SyncState::from_value(&stored, machine, default_label))
}

/// The record as it stands, read only: `None` when the machine has none yet, and nothing is written.
#[must_use]
pub fn peek(home: &Home, default_label: &str) -> Option<SyncState> {
    match store::read_json(&state_path(home)) {
        Read::Json(value) if value.is_object() => {
            let machine = value.get("machine").and_then(Value::as_str)?;
            Some(SyncState::from_value(
                &value,
                machine.to_owned(),
                default_label,
            ))
        }
        _ => None,
    }
}

/// What a machine is called in the vault: its label where it has one, else its host name.
#[must_use]
pub fn this_machine(home: &Home) -> String {
    let host = crate::model::router_state::hostname();
    peek(home, &host).map_or(host, |s| s.label)
}

/// Read, change, write: every writer of the record goes through here.
pub fn update(
    home: &Home,
    default_label: &str,
    change: impl FnOnce(&mut SyncState),
) -> Result<SyncState, StateError> {
    let mut state = read(home, default_label)?;
    change(&mut state);
    write_value(home, &state.to_value())?;
    Ok(state)
}

#[cfg(test)]
mod state_tests;
