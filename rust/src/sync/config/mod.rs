//! The configuration and memory sync (owner, 20 Dec 2026): Claude Code's global configuration
//! and every project's auto-memory travel to every machine in the vault, beside the profiles
//! the journal syncs. Each machine writes its own manifest, `config-<machine>.json`, sealed
//! under the vault key (see `manifest`); the last write per path, by the journal's clock, wins;
//! text changed on two machines merges or keeps a conflict copy (see `merge`). Node machines
//! share the vault until they move: they never read these files (the interop tests prove it),
//! and an unknown journal key would be deleted by their rounds, which is why the
//! configuration has files of its own.
//!
//! [`round`] runs after every journal round; [`config_changed`] runs a config-only round at
//! once for the watcher (`watch`).

pub mod files;
pub mod manifest;
pub mod merge;
pub mod paths;
pub mod watch;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::sync::crypto::Key;
use crate::sync::drive::{self, Drive, DriveFile};
use crate::sync::error::{Result, SyncError};
use crate::sync::journal::Clock;
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::state::{self, lock_path, sync_dir};

use files::Local;
use manifest::{Agreed, Entry, Manifest, Record, Winner};

/// What a config round did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub applied: Vec<String>,
    pub pushed: usize,
    /// Paths whose two versions were kept, one beside the other.
    pub conflicts: Vec<String>,
}

impl Outcome {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.applied.is_empty() && self.pushed == 0 && self.conflicts.is_empty()
    }
}

/// One config round, under the sync lock every round takes.
pub fn round(home: &Home, env: &Env, drive: &dyn Drive, key: &Key) -> Result<Outcome> {
    let lock = Lock::acquire(&lock_path(home), Policy::SYNC).map_err(|_| SyncError::Busy)?;
    let outcome = run_locked(drive, home, env, key);
    drop(lock);
    outcome
}

/// [`round`] for a caller that holds the sync lock (the journal round, mid-flight).
pub fn run_locked(drive: &dyn Drive, home: &Home, env: &Env, key: &Key) -> Result<Outcome> {
    // A machine without Claude Code has nothing to give and nothing to fill.
    if !paths::claude_dir(env).is_dir() {
        return Ok(Outcome::default());
    }
    let state = state::read(home, &crate::model::router_state::hostname())?;
    let dir = sync_dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| SyncError::local(e.to_string()))?;
    let mut record = Record::read(&manifest::record_path(&dir), &state.machine);
    record.manifest.label.clone_from(&state.label);
    let mut work = Work {
        drive,
        listing: drive.list()?,
        blobs: HashMap::new(),
        key,
        env,
        machine: state.machine.clone(),
        clock: Clock::new(&state.machine, record.clock.clone()),
        now: crate::model::time::now_ms(),
        outcome: Outcome::default(),
        labels: HashMap::new(),
    };
    let others = work.others();
    let view = manifest::merge(others.iter().chain(std::iter::once(&record.manifest)));
    let local = files::scan(env);
    let mut names: Vec<String> = Vec::new();
    for name in view
        .iter()
        .map(|(p, _)| p)
        .chain(local.entries.iter().map(|(p, _)| p))
        .chain(record.agreed.iter().map(|(p, _)| p))
    {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let settings_blind = local.unreadable.iter().any(|u| u == "settings.json");
    for name in &names {
        if local.unreadable.contains(name) || (settings_blind && name.starts_with("settings.json#"))
        {
            continue;
        }
        let winner = view.iter().find(|(p, _)| p == name).map(|(_, w)| w);
        let mine = local.get(name);
        let agreed = record.agreed(name).cloned();
        work.settle(&mut record, name, mine, winner, agreed.as_ref())?;
    }
    if work.outcome.pushed > 0 {
        record.manifest.compact(work.now);
        let text = manifest::seal_manifest(&record.manifest, key)?;
        drive::put(
            drive,
            &work.listing,
            &manifest::manifest_name(&record.manifest.machine),
            &text,
        )?;
    }
    record.clock = Some(work.clock.last().clone());
    // Conflict copies a person has dealt with leave the list.
    record.conflicts.retain(|c| {
        c.get("file")
            .and_then(Value::as_str)
            .is_some_and(|f| paths::claude_dir(env).join(f).exists())
    });
    let conflicts = work.outcome.conflicts.len();
    record
        .write(&manifest::record_path(&dir))
        .map_err(|e| SyncError::local(e.to_string()))?;
    if conflicts > 0 {
        tracing::warn!(paths = ?work.outcome.conflicts, "changed here and on another machine; both kept");
    }
    tracing::info!(
        applied = work.outcome.applied.len(),
        pushed = work.outcome.pushed,
        "config round done"
    );
    Ok(work.outcome)
}

/// A config-only round at once (the watcher calls it, debounced by the caller).
pub fn config_changed(home: &Home, env: &Env) -> Result<Outcome> {
    let connection = crate::sync::ops::connect(home, env)?.ok_or_else(|| {
        SyncError::local("this machine is not signed in to Google; run `zclaude sync on`")
    })?;
    let stored = Secrets { home, env }
        .read(Secret::Vault)?
        .unwrap_or_default();
    let key = crate::sync::crypto::decode_key(&stored)?;
    round(home, env, &connection.drive, &key)
}

/// The conflict copies standing on this machine, for `sync status`.
#[must_use]
pub fn conflicts(home: &Home) -> Vec<Value> {
    let machine = state::read(home, &crate::model::router_state::hostname())
        .map_or_else(|_| String::new(), |s| s.machine);
    Record::read(&manifest::record_path(&sync_dir(home)), &machine).conflicts
}

struct Work<'a> {
    drive: &'a dyn Drive,
    listing: Vec<DriveFile>,
    blobs: HashMap<String, Vec<u8>>,
    key: &'a Key,
    env: &'a Env,
    machine: String,
    clock: Clock,
    now: i64,
    outcome: Outcome,
    /// Every machine's name, by id, for the reports.
    labels: HashMap<String, String>,
}

impl Work<'_> {
    fn said(&self, machine: &str, what: &str) -> String {
        let name = self
            .labels
            .get(machine)
            .filter(|l| !l.is_empty())
            .map_or_else(
                || machine.chars().take(8).collect::<String>(),
                std::clone::Clone::clone,
            );
        format!("{what} (from {name})")
    }

    /// Every other machine's manifest; one that does not open is skipped and named.
    fn others(&mut self) -> Vec<Manifest> {
        let own = manifest::manifest_name(&self.machine);
        let mut out = Vec::new();
        for file in self
            .listing
            .iter()
            .filter(|f| manifest::manifest_machine(&f.name).is_some() && f.name != own)
        {
            let Some(machine) = manifest::manifest_machine(&file.name) else {
                continue;
            };
            let machine = machine.to_owned();
            let opened = self.drive.read(&file.id).and_then(|text| {
                manifest::open_manifest(&text, &machine, self.key).map_err(Into::into)
            });
            match opened {
                Ok(manifest) => {
                    self.labels.insert(machine.clone(), manifest.label.clone());
                    out.push(manifest);
                }
                Err(error) => {
                    tracing::warn!(file = %file.name, %error, "a config manifest could not be read; skipped");
                }
            }
        }
        out
    }

    fn blob(&mut self, sha: &str) -> Result<Vec<u8>> {
        if let Some(bytes) = self.blobs.get(sha) {
            return Ok(bytes.clone());
        }
        let name = manifest::blob_name(sha);
        let text = self
            .listing
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| SyncError::Drive(format!("{name} is not in the vault")))?;
        let bytes = manifest::open_blob(&self.drive.read(&text.id)?, sha, self.key)?;
        self.blobs.insert(sha.to_owned(), bytes.clone());
        Ok(bytes)
    }

    /// Store content in the vault when it is not there yet; its hash.
    fn put_blob(&mut self, content: &[u8]) -> Result<String> {
        let sha = manifest::sha256(content);
        let name = manifest::blob_name(&sha);
        if !self.listing.iter().any(|f| f.name == name) {
            let (_, text) = manifest::seal_blob(content, self.key)?;
            let id = self.drive.create(&name, &text)?;
            self.listing.push(DriveFile {
                id,
                name: name.clone(),
                created_time: String::new(),
            });
        }
        self.blobs.insert(sha.clone(), content.to_vec());
        Ok(sha)
    }

    /// What to do with one path, from what this machine holds (`mine`), the newest write in the
    /// vault (`winner`) and what was last agreed (`agreed`), done and recorded.
    fn settle(
        &mut self,
        record: &mut Record,
        name: &str,
        mine: Option<&Local>,
        winner: Option<&Winner>,
        agreed: Option<&Agreed>,
    ) -> Result<()> {
        let mine_sha = mine.map(|m| manifest::sha256(&m.content));
        // Nothing held here, and nothing or a deletion in the vault: nothing to do.
        if mine.is_none() && winner.is_none_or(|w| w.entry.is_tombstone()) {
            return Ok(());
        }
        // Both hold the same content: agreed, unless it already was at this very stamp.
        if let Some(w) = winner
            && let Some(sha) = &w.entry.blob
            && mine_sha.as_deref() == Some(sha.as_str())
            && agreed.is_none_or(|a| a.h != w.entry.h || a.blob.as_deref() != Some(sha.as_str()))
        {
            record.set_agreed(
                name,
                Some(Agreed {
                    h: w.entry.h.clone(),
                    blob: Some(sha.clone()),
                }),
            );
            return Ok(());
        }
        // Held here and absent from the vault: this machine's value is the only one.
        let Some(w) = winner else {
            if let Some(mine) = mine {
                self.push(record, name, mine)?;
            }
            return Ok(());
        };
        let Some(agreed) = agreed else {
            return match (mine, w.entry.blob.as_ref()) {
                (None, _) => self.take(record, name, w, None),
                // A deletion this machine never saw does not reach a value it holds.
                (Some(mine), None) => self.push(record, name, mine),
                (Some(mine), Some(sha)) => self.both_changed(record, name, mine, w, sha, None),
            };
        };
        let remote_changed = w.entry.h != agreed.h;
        let local_changed = mine_sha != agreed.blob;
        if !remote_changed {
            if local_changed {
                match mine {
                    Some(mine) => self.push(record, name, mine)?,
                    None => self.push_tombstone(record, name),
                }
            }
            return Ok(());
        }
        if !local_changed {
            // This machine's last write is being replaced by one that never saw it (the other
            // machine kept its own in the conflict): keep a copy here too.
            let displaced =
                mine.filter(|_| agreed.blob.is_some() && w.entry.vs.as_ref() == Some(&agreed.h));
            return self.take(record, name, w, displaced);
        }
        // Both changed since they last agreed. The change made here wins, except a deletion
        // here against an edit elsewhere: the edit is the newer intent.
        match (mine, w.entry.blob.as_ref()) {
            (None, Some(_)) => self.take(record, name, w, None),
            (Some(_), None) => {
                if let Some(mine) = mine {
                    self.push(record, name, mine)?;
                }
                Ok(())
            }
            (Some(mine), Some(sha)) => self.both_changed(record, name, mine, w, sha, Some(agreed)),
            (None, None) => Ok(()),
        }
    }

    /// The vault's value taken here, or its deletion followed; `displaced` is this machine's own
    /// last write when that is what the value replaced.
    fn take(
        &mut self,
        record: &mut Record,
        name: &str,
        w: &Winner,
        displaced: Option<&Local>,
    ) -> Result<()> {
        if let Some(sha) = &w.entry.blob {
            let content = self.blob(sha)?;
            let said = files::apply(self.env, name, Some(&w.entry), &content)?;
            self.outcome.applied.push(self.said(&w.machine, &said));
            if let Some(mine) = displaced {
                let copy = self.conflict_copy(name, &mine.content, "here")?;
                let who = self.said(&w.machine, "kept");
                self.outcome.applied.push(format!(
                    "{name}: this machine's earlier version kept as the other"
                ));
                self.note_conflict(record, name, &copy, &who);
            }
            record.manifest.set(name, w.entry.clone());
        } else {
            let said = files::apply(self.env, name, None, &[])?;
            self.outcome.applied.push(self.said(&w.machine, &said));
            // This machine's own earlier entry gives way to the same deletion, so no
            // machine still reading only ours brings the file back.
            if record.manifest.get(name).is_some() {
                record.manifest.set(name, w.entry.clone());
            }
        }
        record.set_agreed(
            name,
            Some(Agreed {
                h: w.entry.h.clone(),
                blob: w.entry.blob.clone(),
            }),
        );
        Ok(())
    }

    fn push(&mut self, record: &mut Record, name: &str, mine: &Local) -> Result<()> {
        let sha = self.put_blob(&mine.content)?;
        // The stamp is the clock's (it orders writes); when the file was written is kept
        // beside it, so two machines that edited the same file are compared by their edits.
        let stamp = self.clock.tick(self.now);
        record.manifest.set(
            name,
            Entry {
                h: stamp.clone(),
                blob: Some(sha.clone()),
                mode: mine.mode,
                link: mine.link,
                t: mine.mtime.min(self.now),
                vs: None,
            },
        );
        record.set_agreed(
            name,
            Some(Agreed {
                h: stamp,
                blob: Some(sha),
            }),
        );
        self.outcome.pushed += 1;
        Ok(())
    }

    fn push_tombstone(&mut self, record: &mut Record, name: &str) {
        let stamp = self.clock.tick(self.now);
        record.manifest.set(
            name,
            Entry {
                h: stamp.clone(),
                blob: None,
                mode: 0,
                link: false,
                t: self.now,
                vs: None,
            },
        );
        record.set_agreed(
            name,
            Some(Agreed {
                h: stamp,
                blob: None,
            }),
        );
        self.outcome.pushed += 1;
    }

    /// Both changed since `agreed` (or never agreed): an index merges by line, any other text
    /// keeps the newer version and the other beside it.
    fn both_changed(
        &mut self,
        record: &mut Record,
        name: &str,
        mine: &Local,
        w: &Winner,
        sha: &str,
        agreed: Option<&Agreed>,
    ) -> Result<()> {
        let theirs = self.blob(sha)?;
        let base = match agreed.and_then(|a| a.blob.as_ref()) {
            Some(base_sha) => self.blob(base_sha).ok(),
            None => None,
        };
        let is_index = name.rsplit('/').next().is_some_and(|f| f == "MEMORY.md");
        let theirs_newer = w.entry.t > mine.mtime;
        if is_index
            && let (Ok(ours_text), Ok(theirs_text)) = (
                std::str::from_utf8(&mine.content),
                std::str::from_utf8(&theirs),
            )
        {
            let (ours, ours_nl) = merge::lines(ours_text);
            let (their_lines, theirs_nl) = merge::lines(theirs_text);
            let (merged, from_them, from_us) =
                if let Some(Ok(base_text)) = base.as_deref().map(std::str::from_utf8) {
                    let (base_lines, _) = merge::lines(base_text);
                    let (m, newer, older) =
                        merge::merge_index(&base_lines, &ours, &their_lines, theirs_newer);
                    (
                        m,
                        if theirs_newer { newer } else { older },
                        if theirs_newer { older } else { newer },
                    )
                } else {
                    let m = merge::union_index(&ours, &their_lines);
                    (m.clone(), m.len() - ours.len(), ours.len())
                };
            let text = merge::text_of(&merged, ours_nl || theirs_nl);
            let file = files::local_file(self.env, name)
                .ok_or_else(|| SyncError::local(format!("{name} is not a synced path")))?;
            std::fs::write(&file, &text).map_err(|e| {
                SyncError::local(format!("could not write {}: {e}", file.display()))
            })?;
            self.push(
                record,
                name,
                &Local {
                    content: text.as_bytes().to_vec(),
                    mode: mine.mode,
                    link: false,
                    mtime: self.now,
                },
            )?;
            let from = self
                .labels
                .get(&w.machine)
                .cloned()
                .unwrap_or_else(|| w.machine.chars().take(8).collect());
            self.outcome.applied.push(format!(
                "{name} merged with {from}: {from_them} of its lines and {from_us} of this machine's kept"
            ));
            return Ok(());
        }
        // The newer version is the file; the other is kept beside it.
        let theirs_name = self
            .labels
            .get(&w.machine)
            .cloned()
            .unwrap_or_else(|| w.machine.chars().take(8).collect());
        let (kept, copy) = if theirs_newer {
            let copy = self.conflict_copy(name, &mine.content, "here")?;
            files::apply(self.env, name, Some(&w.entry), &theirs)?;
            record.manifest.set(name, w.entry.clone());
            record.set_agreed(
                name,
                Some(Agreed {
                    h: w.entry.h.clone(),
                    blob: w.entry.blob.clone(),
                }),
            );
            ("here".to_owned(), copy)
        } else {
            let copy = self.conflict_copy(name, &theirs, &theirs_name)?;
            self.push(record, name, mine)?;
            // What this write displaced, so a machine still holding it keeps its own copy.
            if let Some(entry) = record.manifest.get(name).cloned() {
                record.manifest.set(
                    name,
                    Entry {
                        vs: Some(w.entry.h.clone()),
                        ..entry
                    },
                );
            }
            ("this machine".to_owned(), copy)
        };
        self.outcome.applied.push(format!(
            "{name} changed here and on {theirs_name}: {kept} kept as the file, the other as {}",
            copy.file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ));
        self.note_conflict(record, name, &copy, &kept);
        Ok(())
    }

    /// The other version of a file, written beside it as `<stem>.conflict-<machine>-<UTC><ext>`.
    fn conflict_copy(
        &mut self,
        name: &str,
        content: &[u8],
        side: &str,
    ) -> Result<std::path::PathBuf> {
        let home = self
            .env
            .get("HOME")
            .or_else(|| self.env.get("USERPROFILE"))
            .unwrap_or_default()
            .to_owned();
        let file = files::local_file(self.env, name)
            .ok_or_else(|| SyncError::local(format!("{name} is not a synced path")))?;
        let file_name = file
            .file_name()
            .map_or_else(|| name.to_owned(), |n| n.to_string_lossy().into_owned());
        let copy = file.with_file_name(files::conflict_name(&file_name, side, self.now));
        if let Some(parent) = copy.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SyncError::local(e.to_string()))?;
        }
        std::fs::write(&copy, files::expand_bytes(content, &home))
            .map_err(|e| SyncError::local(format!("could not write {}: {e}", copy.display())))?;
        Ok(copy)
    }

    /// A conflict kept: in the record (for `sync status`) and the round's report.
    fn note_conflict(
        &mut self,
        record: &mut Record,
        name: &str,
        copy: &std::path::Path,
        kept: &str,
    ) {
        record.conflicts.push(serde_json::json!({
            "path": name,
            "file": files::under_claude(self.env, copy),
            "at": crate::model::time::iso(self.now),
            "kept": kept,
        }));
        self.outcome.conflicts.push(name.to_owned());
    }
}

use serde_json::Value;
