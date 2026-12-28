//! The configuration and memory sync (owner, 20 Dec 2026): Claude Code's global configuration
//! and every project's auto-memory travel to every machine in the vault, beside the profiles
//! the journal syncs. Each machine writes its own manifest, `config-<machine>.json`, sealed
//! under the vault key (see `manifest`); the last write per path, by the journal's clock, wins;
//! text changed on two machines merges or keeps a conflict copy (see `merge`). The
//! configuration has files of its own, since a machine of an older version deletes journal keys
//! it does not know.
//!
//! A blob every manifest has stopped naming is removed [`GRACE_MS`] after the round that first
//! saw it so, by the one machine whose own writes are the newest in the vault (`Work::collect`).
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
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// How many files are read from the vault at once.
const READERS: usize = 8;

/// How long a blob no manifest names stays in the vault (owner, 21 Dec 2026: 30 days). The
/// vault keeps no time of its own, so the clock is the collector's: each machine notes, per
/// blob, when it first saw the blob unnamed (its `sync/config.json`), and the collector removes
/// it once its own clock has moved this far past that. A blob a manifest names again leaves the
/// list. The grace covers a machine that comes back late: what its manifest names is never a
/// candidate, so what the grace protects is the version it merged against, which no manifest
/// names once the writer has moved on.
pub const GRACE_MS: i64 = 30 * 86_400_000;

/// What a config round did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub applied: Vec<String>,
    pub pushed: usize,
    /// Paths whose two versions were kept, one beside the other.
    pub conflicts: Vec<String>,
    /// Blobs removed from the vault, no manifest having named them for [`GRACE_MS`].
    pub collected: usize,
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
    run_locked_at(drive, home, env, key, crate::model::time::now_ms())
}

/// [`run_locked`] at a given moment (the tests move the clock past the grace period).
pub(crate) fn run_locked_at(
    drive: &dyn Drive,
    home: &Home,
    env: &Env,
    key: &Key,
    now: i64,
) -> Result<Outcome> {
    // A machine without Claude Code has nothing to give and nothing to fill.
    if !paths::claude_dir(env).is_dir() {
        return Ok(Outcome::default());
    }
    let state = state::read(home, &crate::model::router_state::hostname())?;
    let dir = sync_dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| SyncError::local(e.to_string()))?;
    let mut record = Record::read(&manifest::record_path(&dir), &state.machine);
    record.manifest.label.clone_from(&state.label);
    // A path that left the synced set is forgotten, never deleted: a deletion would travel, and
    // take the file from a machine that still uses it.
    record.manifest.entries.retain(|(p, _)| paths::synced(p));
    record.agreed.retain(|(p, _)| paths::synced(p));
    let mut work = Work {
        drive,
        listing: drive.list()?,
        blobs: HashMap::new(),
        key,
        env,
        machine: state.machine.clone(),
        clock: Clock::new(&state.machine, record.clock.clone()),
        now,
        outcome: Outcome::default(),
        labels: HashMap::new(),
        skipped_manifests: 0,
    };
    let others = work.others();
    let view = manifest::merge(others.iter().chain(std::iter::once(&record.manifest)));
    let local = files::scan(env);
    let mut names: Vec<String> = Vec::new();
    for name in view
        .iter()
        .map(|(p, _)| p)
        .filter(|p| paths::synced(p))
        .chain(local.entries.iter().map(|(p, _)| p))
        .chain(record.agreed.iter().map(|(p, _)| p))
    {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    work.fetch_ahead(&view, &local, &record);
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
    let collected = work.collect(&mut record, &others);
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
        collected,
        "config round done"
    );
    work.outcome.collected = collected;
    Ok(work.outcome)
}

/// A config-only round at once (the watcher calls it, debounced by the caller).
pub fn config_changed(home: &Home, env: &Env) -> Result<Outcome> {
    let connection = crate::sync::ops::connect(home, env)?.ok_or_else(|| {
        SyncError::local("this machine is not signed in to Google; run `cdeck sync on`")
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
    /// Manifests in the vault this round could not open: a blob they name is unknown, so
    /// nothing is collected that round.
    skipped_manifests: usize,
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
                    out.push(manifest.seen_by(&mut self.clock));
                }
                Err(error) => {
                    self.skipped_manifests += 1;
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

    /// Read what this round will take from the vault, several files at a time: a machine that has
    /// just joined takes hundreds, a second each. One that fails here is read again when its turn
    /// comes, and that failure counts.
    fn fetch_ahead(&mut self, view: &[(String, Winner)], local: &files::Snapshot, record: &Record) {
        let mut wanted: Vec<(&str, &str)> = Vec::new();
        for (name, w) in view.iter().filter(|(name, _)| paths::synced(name)) {
            let Some(sha) = w.entry.blob.as_deref() else {
                continue;
            };
            let known = record.agreed(name).is_some_and(|a| a.h == w.entry.h);
            let here = || local.get(name).map(|m| manifest::sha256(&m.content));
            if !known && here().as_deref() != Some(sha) && !wanted.iter().any(|(s, _)| *s == sha) {
                let blob = manifest::blob_name(sha);
                if let Some(file) = self.listing.iter().find(|f| f.name == blob) {
                    wanted.push((sha, &file.id));
                }
            }
        }
        let next = AtomicUsize::new(0);
        let (drive, key, wanted) = (self.drive, self.key, &wanted);
        let read = || {
            let mut got = Vec::new();
            while let Some((sha, id)) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                let opened = drive
                    .read(id)
                    .and_then(|text| manifest::open_blob(&text, sha, key).map_err(Into::into));
                if let Ok(bytes) = opened {
                    got.push(((*sha).to_owned(), bytes));
                }
            }
            got
        };
        let got: Vec<_> = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..READERS.min(wanted.len()))
                .map(|_| scope.spawn(read))
                .collect();
            readers
                .into_iter()
                .flat_map(|reader| reader.join().unwrap_or_default())
                .collect()
        });
        self.blobs.extend(got);
    }

    fn has_blob(&self, sha: &str) -> bool {
        self.listing
            .iter()
            .any(|f| f.name == manifest::blob_name(sha))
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
        // A blob a manifest names and the vault no longer holds (collected in the round another
        // machine named the same content again): this machine puts it back when it holds the
        // content, and leaves the path to the machine that named it otherwise.
        if let Some(w) = winner
            && let Some(sha) = &w.entry.blob
            && !self.has_blob(sha)
        {
            if mine_sha.as_deref() == Some(sha.as_str()) {
                if let Some(mine) = mine {
                    self.put_blob(&mine.content)?;
                }
            } else if w.machine != self.machine {
                tracing::warn!(path = name, blob = %sha, "named in the vault but not in it; left alone this round");
                return Ok(());
            }
        }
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
                vb: None,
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
                vb: None,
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
        let theirs_newer = w.entry.t > mine.mtime;
        if let Some(key) = paths::settings_key(name)
            && let (Some(ours), Some(theirs_value)) = (
                serde_json::from_slice::<Value>(&mine.content).ok(),
                serde_json::from_slice::<Value>(&theirs).ok(),
            )
        {
            let base_value = base.as_deref().and_then(|b| serde_json::from_slice(b).ok());
            let merged =
                merge::settings(base_value.as_ref(), &ours, &theirs_value, theirs_newer, key);
            return self.merged_settings(
                record,
                name,
                mine,
                w,
                sha,
                &theirs,
                &merged,
                theirs_newer,
            );
        }
        let index = name.rsplit('/').next().is_some_and(|f| f == "MEMORY.md");
        if index
            && let (Ok(ours_text), Ok(theirs_text)) = (
                std::str::from_utf8(&mine.content),
                std::str::from_utf8(&theirs),
            )
        {
            return self.merged_index(
                record,
                name,
                mine,
                &w.machine,
                ours_text,
                theirs_text,
                base.as_deref().and_then(|b| std::str::from_utf8(b).ok()),
                theirs_newer,
            );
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
                        vb: Some(sha.to_owned()),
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

    /// `MEMORY.md`, the index, both changed: merged by line (`merge::merge_index`) and pushed.
    #[allow(clippy::too_many_arguments)]
    fn merged_index(
        &mut self,
        record: &mut Record,
        name: &str,
        mine: &Local,
        machine: &str,
        ours_text: &str,
        theirs_text: &str,
        base_text: Option<&str>,
        theirs_newer: bool,
    ) -> Result<()> {
        let (ours, ours_nl) = merge::lines(ours_text);
        let (their_lines, theirs_nl) = merge::lines(theirs_text);
        let (merged, from_them, from_us) = if let Some(base_text) = base_text {
            let (base_lines, _) = merge::lines(base_text);
            let (m, newer, older) =
                merge::merge_index(&base_lines, &ours, &their_lines, theirs_newer);
            let (them, us) = if theirs_newer {
                (newer, older)
            } else {
                (older, newer)
            };
            (m, them, us)
        } else {
            let m = merge::union_index(&ours, &their_lines);
            let (them, us) = (m.len() - ours.len(), ours.len());
            (m, them, us)
        };
        let text = merge::text_of(&merged, ours_nl || theirs_nl);
        let file = files::local_file(self.env, name)
            .ok_or_else(|| SyncError::local(format!("{name} is not a synced path")))?;
        std::fs::write(&file, &text)
            .map_err(|e| SyncError::local(format!("could not write {}: {e}", file.display())))?;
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
            .get(machine)
            .cloned()
            .unwrap_or_else(|| machine.chars().take(8).collect());
        self.outcome.applied.push(format!(
            "{name} merged with {from}: {from_them} of its lines and {from_us} of this machine's kept"
        ));
        Ok(())
    }

    /// A key of `settings.json` both machines changed, merged (`merge::settings`): the merged
    /// value is the file here and in the vault. Keys changed on both sides took the newer; the
    /// older side's whole value of the key is kept beside the file as for any conflict.
    #[allow(clippy::too_many_arguments)]
    fn merged_settings(
        &mut self,
        record: &mut Record,
        name: &str,
        mine: &Local,
        w: &Winner,
        sha: &str,
        theirs: &[u8],
        merged: &merge::Merged,
        theirs_newer: bool,
    ) -> Result<()> {
        let content =
            serde_json::to_vec(&merged.value).map_err(|e| SyncError::local(e.to_string()))?;
        files::apply(self.env, name, Some(&w.entry), &content)?;
        self.push(
            record,
            name,
            &Local {
                content,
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
        if merged.contested.is_empty() {
            self.outcome.applied.push(format!(
                "{name} merged with {from}: each side's changes kept"
            ));
            return Ok(());
        }
        // The newer side's value of the contested keys is the file; the other side's whole
        // value of the key is kept beside it, and what it displaced is named for the collector.
        let (kept, copy) = if theirs_newer {
            let copy = self.conflict_copy(name, &mine.content, "here")?;
            ("here".to_owned(), copy)
        } else {
            let copy = self.conflict_copy(name, theirs, &from)?;
            if let Some(entry) = record.manifest.get(name).cloned() {
                record.manifest.set(
                    name,
                    Entry {
                        vs: Some(w.entry.h.clone()),
                        vb: Some(sha.to_owned()),
                        ..entry
                    },
                );
            }
            ("this machine".to_owned(), copy)
        };
        let newer = if theirs_newer {
            from.as_str()
        } else {
            "this machine"
        };
        self.outcome.applied.push(format!(
            "{name} merged with {from}: {} changed on both ({}) and {newer}'s value kept as the file, the other as {}",
            if merged.contested.len() == 1 { "one key" } else { "keys" },
            merged.contested.join(", "),
            copy.file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ));
        self.note_conflict(record, name, &copy, &kept);
        Ok(())
    }

    /// Blob collection, the last act of a round. Every machine tracks which blobs no manifest
    /// named (`record.unreferenced`, first seen when); the one whose own writes carry the
    /// newest stamp in the vault removes those past the grace period. One collector, and this
    /// one, because the vault has no compare-and-swap to claim a turn with, the local lock
    /// only orders rounds on one machine, and this rule answers the same on every machine that
    /// reads the same vault: the machine still writing is the one that knows its own uploads
    /// are complete. Two collectors racing (two rounds overlapping) remove the same set twice,
    /// which is idempotent, and nothing under [`GRACE_MS`] old is a candidate either way. A
    /// manifest that did not open stops collection: what it names is unknown, and a machine
    /// still on a version without collection keeps its blobs that way.
    fn collect(&mut self, record: &mut Record, others: &[Manifest]) -> usize {
        let all: Vec<&Manifest> = others
            .iter()
            .chain(std::iter::once(&record.manifest))
            .collect();
        let mut named = std::collections::HashSet::new();
        for manifest in &all {
            for (_, entry) in &manifest.entries {
                named.extend(entry.blob.iter().chain(entry.vb.iter()).cloned());
            }
        }
        let newest = all
            .iter()
            .filter_map(|m| {
                m.entries
                    .iter()
                    .map(|(_, e)| &e.h)
                    .filter(|h| h.machine == m.machine)
                    .max()
                    .cloned()
                    .map(|h| (h, m.machine.clone()))
            })
            .max();
        let collects = newest.is_some_and(|(_, machine)| machine == self.machine);
        let mut still: Vec<(String, i64)> = Vec::new();
        let mut removed = 0;
        let blobs: Vec<(String, String)> = self
            .listing
            .iter()
            .filter_map(|f| {
                Some((
                    f.name
                        .strip_prefix(manifest::BLOB_PREFIX)?
                        .strip_suffix(".json")?
                        .to_owned(),
                    f.id.clone(),
                ))
            })
            .collect();
        for (sha, id) in blobs {
            if named.contains(&sha) {
                continue;
            }
            let since = record
                .unreferenced
                .iter()
                .find(|(s, _)| *s == sha)
                .map_or(self.now, |(_, t)| *t);
            if collects && self.skipped_manifests == 0 && self.now - since >= GRACE_MS {
                match self.drive.remove(&id) {
                    Ok(()) => {
                        removed += 1;
                        self.listing.retain(|f| f.id != id);
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(%error, blob = %sha, "an unreferenced blob could not be removed");
                    }
                }
            }
            still.push((sha, since));
        }
        record.unreferenced = still;
        removed
    }

    /// The other version of a file, written beside it as `<stem>.conflict-<machine>-<UTC><ext>`.
    fn conflict_copy(
        &mut self,
        name: &str,
        content: &[u8],
        side: &str,
    ) -> Result<std::path::PathBuf> {
        let home = self.env.get("HOME").unwrap_or_default().to_owned();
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
