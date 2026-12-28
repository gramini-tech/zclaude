//! The Gemini thought-signature store, kept on disk so a session survives a router restart:
//! `<home>/router/signatures/<session>.json`, one file per session, `{tool_use_id: signature}`,
//! written atomically (mode 0600) on each new signature and read once per session per process.
//! A file untouched for seven days is removed the first time the store is used.
//!
//! The in-memory half is the translator's own [`MemorySignatures`]; this adds only the files.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::model::store::{self, Read};
use crate::providers::translate::gemini::{MemorySignatures, SignatureStore};

/// How long a session's file is kept after it was last written.
pub const KEEP: Duration = Duration::from_hours(7 * 24);

/// The file name of a session: its own text when that is safe in a path, else a digest of it.
fn file_name(session: &str) -> String {
    let safe = !session.is_empty()
        && session.len() <= 100
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let stem = if safe {
        session.to_owned()
    } else {
        Sha256::digest(session.as_bytes())
            .iter()
            .fold(String::from("h-"), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            })
    };
    format!("{stem}.json")
}

#[derive(Debug)]
pub struct DiskSignatures {
    dir: PathBuf,
    memory: MemorySignatures,
    loaded: Mutex<HashSet<String>>,
    pruned: Mutex<bool>,
}

impl DiskSignatures {
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            memory: MemorySignatures::new(),
            loaded: Mutex::new(HashSet::new()),
            pruned: Mutex::new(false),
        }
    }

    /// The store under a cdeck home.
    #[must_use]
    pub fn under(home: &Path) -> Self {
        Self::new(home.join("router").join("signatures"))
    }

    fn path(&self, session: &str) -> PathBuf {
        self.dir.join(file_name(session))
    }

    /// Reads a session's file into memory, once, and removes the stale files the first time.
    fn load(&self, session: &str) {
        {
            let mut pruned = self.pruned.lock().unwrap_or_else(PoisonError::into_inner);
            if !*pruned {
                *pruned = true;
                let _ = prune(&self.dir, crate::model::time::system(), KEEP);
            }
        }
        let first = self
            .loaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.to_owned());
        if !first {
            return;
        }
        if let Read::Json(Value::Object(held)) = store::read_json(&self.path(session)) {
            for (id, signature) in held {
                if let Some(signature) = signature.as_str() {
                    self.memory.put(session, &id, signature);
                }
            }
        }
    }

    fn persist(&self, session: &str) {
        let held: Map<String, Value> = self
            .memory
            .snapshot()
            .get(session)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Err(error) = store::write_json_atomic(&self.path(session), &held, 0o600) {
            // A lost signature is replaced by Google's documented dummy; the request goes on.
            tracing::warn!(target: "router", "signature store not written: {error}");
        }
    }
}

impl SignatureStore for DiskSignatures {
    fn get(&self, session: &str, tool_use_id: &str) -> Option<String> {
        self.load(session);
        self.memory.get(session, tool_use_id)
    }

    fn put(&self, session: &str, tool_use_id: &str, signature: &str) {
        self.load(session);
        if self.memory.get(session, tool_use_id).as_deref() == Some(signature) {
            return;
        }
        self.memory.put(session, tool_use_id, signature);
        self.persist(session);
    }
}

/// Removes the files of `dir` last written more than `keep` before `now` (and any stray
/// half-write). Answers how many went.
#[must_use]
pub fn prune(dir: &Path, now: SystemTime, keep: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|written| now.duration_since(written).ok())
                .is_some_and(|age| age > keep)
        })
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_survives_a_restart_and_stays_in_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let first = DiskSignatures::new(dir.path());
        first.put("s-1", "toolu_a", "sig-a");
        first.put("s-2", "toolu_a", "sig-other");
        let second = DiskSignatures::new(dir.path());
        assert_eq!(second.get("s-1", "toolu_a").as_deref(), Some("sig-a"));
        assert_eq!(second.get("s-2", "toolu_a").as_deref(), Some("sig-other"));
        assert_eq!(second.get("s-1", "toolu_b"), None);
        assert!(dir.path().join("s-1.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_and_a_session_id_never_escapes_the_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = DiskSignatures::new(dir.path().join("signatures"));
        store.put("../../etc/passwd", "t", "sig");
        let names: Vec<String> = std::fs::read_dir(dir.path().join("signatures"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(
            names[0].starts_with("h-")
                && std::path::Path::new(&names[0])
                    .extension()
                    .is_some_and(|e| e == "json"),
            "{names:?}"
        );
        let mode = std::fs::metadata(dir.path().join("signatures").join(&names[0]))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn files_older_than_seven_days_are_removed_and_newer_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("old.json"), "{}").unwrap();
        std::fs::write(dir.path().join("new.json"), "{}").unwrap();
        let old = std::fs::File::options()
            .write(true)
            .open(dir.path().join("old.json"))
            .unwrap();
        let eight_days_ago = crate::model::time::system() - Duration::from_hours(8 * 24);
        old.set_modified(eight_days_ago).unwrap();
        assert_eq!(prune(dir.path(), crate::model::time::system(), KEEP), 1);
        assert!(!dir.path().join("old.json").exists());
        assert!(dir.path().join("new.json").exists());
    }

    #[test]
    fn an_unreadable_file_is_an_empty_session() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.json"), "{not json").unwrap();
        let store = DiskSignatures::new(dir.path());
        assert_eq!(store.get("s", "t"), None);
        store.put("s", "t", "sig");
        assert_eq!(
            DiskSignatures::new(dir.path()).get("s", "t").as_deref(),
            Some("sig")
        );
    }
}
