//! The config manifest: `config-<machine>.json` in the vault, sealed under the vault key with
//! the file's name as additional data, in the envelope Node uses for journals (`v`, `machine`
//! in the clear, everything else sealed) under a name Node never reads. Its plaintext is
//! `{"v":1,"machine","entries":{"<path>":{"h":[wall,counter,machine],"blob":"<sha256>"|null,"mode":420,"link":false}}}`:
//! one entry per synced path; `blob: null` is a deletion, stamped like any write. The content of a path lives in its
//! own file, `blob-<sha256 of the content>.json`, sealed the same way, written once, so a file
//! of a few megabytes is uploaded only when it changes; one no manifest names any more is
//! removed after a grace period (`GRACE_MS` and `Work::collect`, in the parent module).
//!
//! This machine's own manifest, what it last agreed per path and when it first saw each blob
//! unnamed live in `sync/config.json` (a file of its own: Node rebuilds `state.json` from its
//! known fields).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::sync::crypto::{CryptoError, Key, Sealed, open, seal};
use crate::sync::journal::{Clock, Stamp};

pub const MANIFEST_PREFIX: &str = "config-";
pub const BLOB_PREFIX: &str = "blob-";

/// One path as a manifest holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub h: Stamp,
    /// SHA-256 of the content as it travels (tokenised), lower-case hex; `None` is a deletion.
    pub blob: Option<String>,
    pub mode: u32,
    /// A symlink: the content is the target path.
    pub link: bool,
    /// Set when this write displaced, in a conflict, the value whose stamp this is: a machine
    /// still holding that value keeps a copy of its own when it takes this one.
    pub vs: Option<Stamp>,
    /// The blob of that displaced version, so it outlives the manifest that held it: a machine
    /// still on the displaced side keeps its own copy from its disk, never from here, so this
    /// only keeps the vault able to show what a conflict replaced.
    pub vb: Option<String>,
    /// When the file was written, as its writer's clock read its mtime (the stamp is issued
    /// when it was pushed, which on a machine that just synced is later than the write).
    pub t: i64,
}

impl Entry {
    #[must_use]
    pub const fn is_tombstone(&self) -> bool {
        self.blob.is_none()
    }

    /// From its stored object; `None` when its stamp is not one. A field this does not know
    /// is ignored, so a manifest of a later version still opens.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            h: Stamp::from_value(value.get("h")?)?,
            blob: value.get("blob").and_then(Value::as_str).map(str::to_owned),
            mode: u32::try_from(value.get("mode").and_then(Value::as_i64).unwrap_or(0o644))
                .unwrap_or(0o644),
            link: value.get("link").and_then(Value::as_bool) == Some(true),
            t: value.get("t").and_then(Value::as_i64).unwrap_or(0),
            vs: value.get("vs").and_then(Stamp::from_value),
            vb: value.get("vb").and_then(Value::as_str).map(str::to_owned),
        })
    }
}

/// A machine's config manifest, as this machine keeps its own and reads the others'.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    pub machine: String,
    /// The machine's name as its record holds it, for the reports.
    pub label: String,
    /// In the order the paths were first written.
    pub entries: Vec<(String, Entry)>,
}

impl Manifest {
    /// What `clock` stamps from now on comes after all that is in here, also where that machine's
    /// clock is ahead of this one's.
    #[must_use]
    pub fn seen_by(self, clock: &mut Clock) -> Self {
        for (_, entry) in &self.entries {
            clock.observe(&entry.h);
        }
        self
    }

    #[must_use]
    pub fn empty(machine: &str) -> Self {
        Self {
            machine: machine.to_owned(),
            label: String::new(),
            entries: Vec::new(),
        }
    }

    #[must_use]
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.entries.iter().find(|(p, _)| p == path).map(|(_, e)| e)
    }

    /// Set a path's entry, keeping a path's place when it has one.
    pub fn set(&mut self, path: &str, entry: Entry) {
        crate::sync::set_in_place(&mut self.entries, path, entry);
    }

    pub fn remove(&mut self, path: &str) {
        self.entries.retain(|(p, _)| p.as_str() != path);
    }

    /// The manifest as stored in the vault.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "v": 1, "machine": self.machine, "label": self.label, "entries": self.entries_value() })
    }

    /// Its entries, by path.
    #[must_use]
    pub fn entries_value(&self) -> Value {
        let mut entries = Map::new();
        for (path, entry) in &self.entries {
            entries.insert(
                path.clone(),
                json!({
                    "h": entry.h.to_value(),
                    "blob": entry.blob,
                    "mode": entry.mode,
                    "link": entry.link,
                    "t": entry.t,
                    "vs": entry.vs.as_ref().map(Stamp::to_value),
                    "vb": entry.vb,
                }),
            );
        }
        Value::Object(entries)
    }

    /// From its plaintext; `None` when it is not a version this reads.
    #[must_use]
    pub fn from_value(value: &Value, machine: &str) -> Option<Self> {
        if value.get("v").and_then(Value::as_i64) != Some(1)
            || value.get("machine")?.as_str()? != machine
        {
            return None;
        }
        let mut entries = Vec::new();
        for (path, entry) in value.get("entries")?.as_object()? {
            entries.push((path.clone(), Entry::from_value(entry)?));
        }
        Some(Self {
            machine: machine.to_owned(),
            label: value
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            entries,
        })
    }

    /// Without deletions this machine issued 90 days ago or more.
    pub fn compact(&mut self, now: i64) {
        self.entries.retain(|(_, e)| {
            !e.is_tombstone() || e.h.wall + crate::sync::journal::TOMBSTONE_DAYS * 86_400_000 > now
        });
    }
}

#[must_use]
pub fn manifest_name(machine: &str) -> String {
    format!("{MANIFEST_PREFIX}{machine}.json")
}

#[must_use]
pub fn blob_name(sha: &str) -> String {
    format!("{BLOB_PREFIX}{sha}.json")
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
    crate::model::paths::hex(&Sha256::digest(bytes))
}

fn envelope(machine: &str, sealed: &Sealed) -> String {
    json!({ "v": 1, "machine": machine, "sealed": sealed.to_value() }).to_string()
}

pub fn seal_manifest(manifest: &Manifest, key: &Key) -> Result<String, CryptoError> {
    let plain = manifest.to_value().to_string();
    let name = manifest_name(&manifest.machine);
    Ok(envelope(
        &manifest.machine,
        &seal(key, plain.as_bytes(), &name)?,
    ))
}

/// A manifest from its stored bytes; refuses one not sealed under its own file name or not of its machine.
pub fn open_manifest(text: &str, machine: &str, key: &Key) -> Result<Manifest, CryptoError> {
    let name = manifest_name(machine);
    let outer: Value =
        serde_json::from_str(text).map_err(|_| CryptoError::BadCiphertext(name.clone()))?;
    if outer.get("v").and_then(Value::as_i64) != Some(1)
        || outer.get("machine").and_then(Value::as_str) != Some(machine)
    {
        return Err(CryptoError::BadCiphertext(name));
    }
    let plain = open(key, &Sealed::from_value(outer.get("sealed")), &name)?;
    let inner: Value =
        serde_json::from_slice(&plain).map_err(|_| CryptoError::BadCiphertext(name.clone()))?;
    Manifest::from_value(&inner, machine).ok_or(CryptoError::BadCiphertext(name))
}

pub fn seal_blob(content: &[u8], key: &Key) -> Result<(String, String), CryptoError> {
    let sha = sha256(content);
    let text = envelope("", &seal(key, content, &blob_name(&sha))?);
    Ok((sha, text))
}

/// A blob from its stored bytes; refuses one whose content is not the hash its name holds.
pub fn open_blob(text: &str, sha: &str, key: &Key) -> Result<Vec<u8>, CryptoError> {
    let name = blob_name(sha);
    let outer: Value =
        serde_json::from_str(text).map_err(|_| CryptoError::BadCiphertext(name.clone()))?;
    let content = open(key, &Sealed::from_value(outer.get("sealed")), &name)?;
    if sha256(&content) != sha {
        return Err(CryptoError::BadCiphertext(name));
    }
    Ok(content)
}

/// What this machine agreed for a path: the stamp it agreed at and the content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    pub h: Stamp,
    /// The content agreed, `None` for a deletion.
    pub blob: Option<String>,
}

/// This machine's own config record, `sync/config.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Record {
    pub machine: String,
    pub clock: Option<Stamp>,
    pub manifest: Manifest,
    /// Per path, what was last agreed.
    pub agreed: Vec<(String, Agreed)>,
    /// Conflict copies written here and still standing, in time order: the entry, the copy
    /// (its path under the Claude directory), when, and whose version the copy holds.
    pub conflicts: Vec<Value>,
    /// Per blob no manifest named when this machine last rounded, when (its own clock) it first
    /// saw it so; the collector removes it [`super::GRACE_MS`] after that. A blob named again
    /// leaves the list, and starts afresh when it is unnamed once more.
    pub unreferenced: Vec<(String, i64)>,
}

/// A machine's id as its manifest's file name holds it, or `None` for a name that is not one.
#[must_use]
pub fn manifest_machine(file_name: &str) -> Option<&str> {
    file_name
        .strip_prefix(MANIFEST_PREFIX)?
        .strip_suffix(".json")
        .filter(|id| !id.is_empty())
}

impl Record {
    #[must_use]
    pub fn new(machine: &str) -> Self {
        let mut manifest = Manifest::empty(machine);
        manifest.label = String::new();
        Self {
            machine: machine.to_owned(),
            clock: None,
            manifest,
            agreed: Vec::new(),
            conflicts: Vec::new(),
            unreferenced: Vec::new(),
        }
    }

    #[must_use]
    pub fn agreed(&self, path: &str) -> Option<&Agreed> {
        self.agreed.iter().find(|(p, _)| p == path).map(|(_, a)| a)
    }

    pub fn set_agreed(&mut self, path: &str, agreed: Option<Agreed>) {
        self.agreed.retain(|(p, _)| p.as_str() != path);
        if let Some(agreed) = agreed {
            self.agreed.push((path.to_owned(), agreed));
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut agreed = Map::new();
        for (path, a) in &self.agreed {
            agreed.insert(path.clone(), json!({ "h": a.h.to_value(), "blob": a.blob }));
        }
        json!({
            "v": 1,
            "machine": self.machine,
            "clock": self.clock.as_ref().map(Stamp::to_value),
            "entries": self.manifest.entries_value(),
            "agreed": agreed,
            "conflicts": self.conflicts,
            "unreferenced": Value::Object(
                self.unreferenced
                    .iter()
                    .map(|(sha, since)| (sha.clone(), json!(since)))
                    .collect(),
            ),
        })
    }

    /// From `sync/config.json`; a missing or unreadable file is an empty record for `machine`.
    #[must_use]
    pub fn read(path: &Path, machine: &str) -> Self {
        let crate::model::store::Read::Json(value) = crate::model::store::read_json(path) else {
            return Self::new(machine);
        };
        let value = Value::Object(value.as_object().cloned().unwrap_or_default());
        let mut manifest = Manifest::empty(machine);
        if let Some(entries) = value.get("entries").and_then(Value::as_object) {
            manifest.entries = entries
                .iter()
                .filter_map(|(path, e)| Some((path.clone(), Entry::from_value(e)?)))
                .collect();
        }
        let agreed = value
            .get("agreed")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(path, a)| {
                        Some((
                            path.clone(),
                            Agreed {
                                h: Stamp::from_value(a.get("h")?)?,
                                blob: a.get("blob").and_then(Value::as_str).map(str::to_owned),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            machine: machine.to_owned(),
            clock: value.get("clock").and_then(Stamp::from_value),
            manifest,
            agreed,
            conflicts: value
                .get("conflicts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            unreferenced: value
                .get("unreferenced")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(sha, since)| Some((sha.clone(), since.as_i64()?)))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        crate::model::store::write_json_atomic(path, &self.to_value(), 0o600)
    }
}

/// Per path, the newest write across manifests, and the machine it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Winner {
    pub entry: Entry,
    pub machine: String,
}

/// The merged view of every manifest, in first-seen order.
#[must_use]
pub fn merge<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> Vec<(String, Winner)> {
    let mut view: Vec<(String, Winner)> = Vec::new();
    for manifest in manifests {
        for (path, entry) in &manifest.entries {
            let newer = view
                .iter()
                .find(|(p, _)| p == path)
                .is_none_or(|(_, held)| entry.h > held.entry.h);
            if newer {
                let winner = Winner {
                    entry: entry.clone(),
                    machine: manifest.machine.clone(),
                };
                match view.iter_mut().find(|(p, _)| p == path) {
                    Some((_, held)) => *held = winner,
                    None => view.push((path.clone(), winner)),
                }
            }
        }
    }
    view
}

/// This machine's own config record, beside the state file.
#[must_use]
pub fn record_path(sync_dir: &Path) -> PathBuf {
    sync_dir.join("config.json")
}
