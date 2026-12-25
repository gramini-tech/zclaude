//! One sync round (src/sync/engine.js): read every machine's journal from Drive,
//! reconcile with this machine's state, apply what changed elsewhere, record what
//! changed here, and upload this machine's journal when it moved.
//!
//! Reconciling a key is [`decide`], a total function of what the vault holds, what
//! this machine holds and what this machine last agreed on.

use std::path::Path;

use crate::model::env::Env;
use crate::model::lock::{Lock, LockError, Policy};
use crate::model::paths::Home;
use serde_json::Value;

use crate::model::time::iso;
use crate::sync::collate::hash_of;
use crate::sync::crypto::{DeviceKey, Key, decode_key, keyring_opens};
use crate::sync::devices::{
    Me, device_key, forget_devices, list_devices, pending_requests, reconcile_device,
};
use crate::sync::drive::{Drive, DriveFile};
use crate::sync::error::{Result, SyncError};
use crate::sync::journal::{
    Clock, Journal, Winner, journal_name, merge, open_journal, seal_journal,
};
use crate::sync::local::Local;
use crate::sync::remote_login::receive_logins;
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::state::{Agreed, SyncState, lock_path, own_journal_path, sync_dir, update};
use crate::sync::vault::KEYRING_NAME;

/// The order keys are applied in: a profile exists before its credential, and pins and the active account come last.
const ORDER: [&str; 5] = ["profile", "secret", "router", "active", "pin"];

fn rank_of(key: &str) -> usize {
    let kind = key.split('/').next().unwrap_or_default();
    ORDER.iter().position(|k| *k == kind).unwrap_or(ORDER.len())
}

/// What to do with one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Both hold the same value: record it.
    Agree,
    /// Take the winner here (null deletes).
    Apply,
    /// Write this machine's value to the vault.
    Push,
    /// A join with the same profile name for another account: move this one aside, then take the winner.
    Rename,
}

/// Who a profile value belongs to, where that can be told: a Claude account's uuid and
/// organisation, a Z.ai account's email (which travels with its key), a server of the owner's
/// own by its address and model. `None` when it cannot be told. Reads the synced record
/// (`sync::local::portable`), or its version 1 shape as an earlier cdeck wrote it.
#[must_use]
pub fn profile_identity(value: &Value, secret: Option<&Value>) -> Option<String> {
    let value = &crate::model::registry::v1::convert_synced(value).unwrap_or_else(|| value.clone());
    let profile = value.as_object()?;
    let text = |name: &str| {
        profile
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    // A profile that states which account its key belongs to (Google's project) is told by that.
    if !text("identity").is_empty() {
        return Some(text("identity").to_owned());
    }
    match text("provider") {
        "local" => {
            let server = profile.get("server")?;
            let model = server
                .get("model")
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(format!(
                "{}|{model}",
                server
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ))
        }
        "zai" => {
            let email = secret
                .and_then(|s| s.get("email"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            (!email.is_empty()).then(|| format!("zai:{email}"))
        }
        _ => {
            let account = profile.get("login").and_then(|l| l.get("account"))?;
            let uuid = account
                .get("accountUuid")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())?;
            let org = account
                .get("organizationUuid")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(format!("{uuid}|{org}"))
        }
    }
}

/// Whether two profile values are the same account's: by identity where both have one, else by provider and address.
fn same_account(
    mine: &Value,
    mine_secret: Option<&Value>,
    theirs: &Value,
    theirs_secret: Option<&Value>,
) -> bool {
    if let (Some(a), Some(b)) = (
        profile_identity(mine, mine_secret),
        profile_identity(theirs, theirs_secret),
    ) {
        return a == b;
    }
    let v2 = |v: &Value| crate::model::registry::v1::convert_synced(v).unwrap_or_else(|| v.clone());
    let (mine, theirs) = (v2(mine), v2(theirs));
    {
        let address = |v: &Value| {
            let text = |n: &str| {
                v.get(n)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            format!(
                "{}|{}",
                text("provider"),
                v.get("server")
                    .and_then(|s| s.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            )
        };
        address(&mine) == address(&theirs)
    }
}

fn same_stamp(a: &Value, b: Option<&Value>) -> bool {
    a == b.unwrap_or(&Value::Null)
}

/// The three inputs of the merge table, with the credentials a profile's identity is read from.
pub struct Case<'a> {
    pub key: &'a str,
    /// The newest write in the vault (`None`: no machine wrote the key; a null value: a deletion).
    pub winner: Option<&'a Winner>,
    /// This machine's value (`Null`: absent).
    pub mine: &'a Value,
    /// What this machine last agreed for the key (`None`: never, which makes this round a join).
    pub agreed: Option<&'a Agreed>,
    pub mine_secret: Option<&'a Value>,
    pub winner_secret: Option<&'a Value>,
}

/// What to do with one key, as a total function of the case.
#[must_use]
pub fn decide(case: &Case<'_>) -> Option<Action> {
    let Case {
        key,
        winner,
        mine,
        agreed,
        ..
    } = case;
    // Nothing held here, and nothing or a deletion in the vault: nothing to do.
    if mine.is_null() && winner.is_none_or(|w| w.value.is_null()) {
        return None;
    }
    let mine_hash = hash_of(mine);
    if let Some(w) = winner
        && hash_of(&w.value) == mine_hash
    {
        let settled =
            agreed.is_some_and(|a| same_stamp(&w.h.to_value(), Some(&a.h)) && a.hash == mine_hash);
        return if settled { None } else { Some(Action::Agree) };
    }
    // Held here and absent from the vault: this machine's value is the only one.
    let Some(w) = winner else {
        return Some(Action::Push);
    };
    let Some(agreed) = agreed else {
        return decide_join(case, w);
    };
    let remote_changed = !same_stamp(&w.h.to_value(), Some(&agreed.h));
    let local_changed = mine_hash != agreed.hash;
    if !remote_changed {
        return local_changed.then_some(Action::Push);
    }
    if !local_changed {
        return Some(Action::Apply);
    }
    // Both changed since they last agreed. The change made here wins, except a deletion here
    // against an edit elsewhere: the edit is the newer intent.
    let _ = key;
    Some(if mine.is_null() && !w.value.is_null() {
        Action::Apply
    } else {
        Action::Push
    })
}

/// A key this machine has never agreed on: what joining it means.
fn decide_join(case: &Case<'_>, winner: &Winner) -> Option<Action> {
    if case.mine.is_null() {
        return (!winner.value.is_null()).then_some(Action::Apply);
    }
    // A deletion this machine never saw does not reach a value it holds.
    if winner.value.is_null() {
        return Some(Action::Push);
    }
    if case.key.starts_with("profile/")
        && !same_account(
            case.mine,
            case.mine_secret,
            &winner.value,
            case.winner_secret,
        )
    {
        return Some(Action::Rename);
    }
    // Otherwise the vault's state is what joining asks for.
    Some(Action::Apply)
}

/// What a round did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    pub applied: Vec<String>,
    pub pushed: Vec<String>,
    pub conflicts: Vec<String>,
    pub machines: Vec<String>,
    pub pending: Vec<Value>,
}

/// The round's own dependencies besides the Drive.
pub struct Round<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub now: &'a dyn Fn() -> i64,
    /// The vault key; read from this machine's secret store when absent.
    pub vault_key: Option<Key>,
}

fn default_label() -> String {
    crate::model::router_state::hostname()
}

/// Run one round: the sync lock held, the record updated at the end.
pub fn sync_round(drive: &dyn Drive, round: &Round<'_>, local: &mut Local<'_>) -> Result<Outcome> {
    let _ = std::fs::create_dir_all(sync_dir(round.home));
    let _lock = Lock::acquire(&lock_path(round.home), Policy::SYNC).map_err(|e| match e {
        LockError::Busy(_) => SyncError::Busy,
        LockError::Io { path, source } => {
            SyncError::local(format!("could not take {}: {source}", path.display()))
        }
    })?;
    let secrets = Secrets {
        home: round.home,
        env: round.env,
    };
    let state = crate::sync::state::read(round.home, &default_label())?;
    let vault_key = match round.vault_key {
        Some(key) => key,
        None => decode_key(&secrets.read(Secret::Vault)?.unwrap_or_default())?,
    };
    let files = drive.list()?;
    if crate::link::book::was_removed(drive, &files, &state.machine, &vault_key) {
        return Err(SyncError::Removed);
    }
    let journals = pull_journals(drive, &files, &state, &vault_key)?;
    let own_before = read_own_journal(round.home, &state, &vault_key)?;
    let view = merge(journals.iter().chain(std::iter::once(&own_before)));
    let mut clock = Clock::new(&state.machine, state.clock.clone());
    for (_, winner) in &view {
        clock.observe(&winner.h);
    }
    let snapshot = local.snapshot();
    let mut keys: Vec<&str> = Vec::new();
    for key in view
        .iter()
        .map(|(k, _)| k.as_str())
        .chain(snapshot.iter().map(|(k, _)| k.as_str()))
    {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort_by_key(|k| rank_of(k));
    let mut work = Work {
        state,
        own: own_before,
        clock,
        outcome: Outcome::default(),
        journals: &journals,
        view: &view,
        snapshot: &snapshot,
        now: round.now,
    };
    for key in keys {
        work.settle(key, local)?;
    }
    finish_round(drive, round, local, work, &files, &vault_key, &secrets)
}

/// The tail of a round: push the journal, then the vault's logins, devices and requests.
fn finish_round(
    drive: &dyn Drive,
    round: &Round<'_>,
    local: &Local<'_>,
    work: Work<'_>,
    files: &[DriveFile],
    vault_key: &Key,
    secrets: &Secrets<'_>,
) -> Result<Outcome> {
    let Work {
        state,
        own,
        clock,
        mut outcome,
        journals,
        now,
        ..
    } = work;
    let at = now();
    if !outcome.pushed.is_empty() {
        push_journal(drive, files, own, vault_key, round.home, at)?;
    }
    // Machines asking to join, for `sync status`, the editor and the watch's notice.
    outcome.pending = pending_requests(drive, Some(&state.machine), at, Some(files))?
        .into_iter()
        .map(|p| serde_json::json!({ "machine": p.machine, "label": p.label, "code": p.code, "at": p.at }))
        .collect();
    let device = device_key(secrets)?;
    let me = Me {
        machine: state.machine.clone(),
        label: state.label.clone(),
        public_key: device.public_key.clone(),
    };
    // This machine's record under the id it answers to, and the ids it once had under the same device
    // key, whose logins are still its own; those records go once their logins are taken.
    let former = reconcile_device(drive, files, &me, at)?;
    let received = receive_logins(drive, files, (&state.machine, &former), &device, at, local)?;
    for name in &received.installed {
        outcome
            .applied
            .push(format!("{name}: signed in from another machine"));
    }
    for (profile, why) in &received.failed {
        tracing::warn!(%profile, %why, "a login for this machine was not installed");
    }
    forget_devices(drive, files, &former);
    let here = crate::link::book::Here {
        home: round.home,
        env: round.env,
        machine: &state.machine,
        label: &state.label,
        device: &device,
        vault_key,
    };
    if let Err(error) = crate::link::book::exchange(drive, files, &here, &former) {
        tracing::warn!(%error, "the other machines' addresses were not read");
    }
    let devices: Vec<Value> = list_devices(drive, Some(files))?
        .into_iter()
        .map(|d| serde_json::json!({ "machine": d.machine, "label": d.label, "at": d.at }))
        .collect();
    if !outcome.conflicts.is_empty() {
        tracing::warn!(keys = ?outcome.conflicts, "changed here and elsewhere; this machine's change kept");
    }
    // The configuration and memory sync runs under this same lock, after the journal round.
    match crate::sync::config::run_locked(drive, round.home, round.env, vault_key) {
        Ok(config) => {
            if config.pushed > 0 {
                outcome.applied.push(format!(
                    "sent {} configuration change{} from this machine",
                    config.pushed,
                    if config.pushed == 1 { "" } else { "s" }
                ));
            }
            outcome.applied.extend(config.applied);
            outcome.conflicts.extend(config.conflicts);
        }
        Err(error) => {
            tracing::warn!(%error, "the configuration round failed");
            outcome
                .applied
                .push(format!("configuration not synced this round: {error}"));
        }
    }
    let (applied, stamp, pending) = (
        state.applied.clone(),
        clock.last().clone(),
        outcome.pending.clone(),
    );
    update(round.home, &default_label(), move |latest| {
        latest.clock = Some(stamp);
        latest.applied = applied;
        latest.pending = pending;
        latest.devices = devices;
        latest.last_sync = Some(iso(at));
        latest.last_error = None;
    })?;
    outcome.machines = std::iter::once(state.label.clone())
        .chain(journals.iter().map(|j| {
            if j.label.is_empty() {
                j.machine.clone()
            } else {
                j.label.clone()
            }
        }))
        .collect();
    tracing::info!(
        applied = outcome.applied.len(),
        pushed = outcome.pushed.len(),
        machines = outcome.machines.len(),
        "round done"
    );
    Ok(outcome)
}

struct Work<'a> {
    state: SyncState,
    own: Journal,
    clock: Clock,
    outcome: Outcome,
    journals: &'a [Journal],
    view: &'a [(String, Winner)],
    snapshot: &'a [(String, Value)],
    now: &'a dyn Fn() -> i64,
}

impl Work<'_> {
    fn machine_label(&self, machine: &str) -> String {
        if machine == self.state.machine {
            return "this machine".to_owned();
        }
        self.journals
            .iter()
            .find(|j| j.machine == machine)
            .map(|j| j.label.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| machine.chars().take(8).collect())
    }

    /// Do what [`decide`] says for one key, recording it: the agreed value and stamp, what was
    /// applied here, and what this machine wrote.
    fn settle(&mut self, key: &str, local: &mut Local<'_>) -> Result<()> {
        let winner = self.view.iter().find(|(k, _)| k == key).map(|(_, w)| w);
        let mine = self
            .snapshot
            .iter()
            .find(|(k, _)| k == key)
            .map_or(&Value::Null, |(_, v)| v);
        let name = key.split_once('/').map_or("", |(_, n)| n);
        let secret_key = format!("secret/{name}");
        let mine_secret = (!mine.is_null())
            .then(|| {
                self.snapshot
                    .iter()
                    .find(|(k, _)| *k == secret_key)
                    .map(|(_, v)| v)
            })
            .flatten();
        let winner_secret = winner
            .filter(|w| !w.value.is_null())
            .and_then(|_| self.view.iter().find(|(k, _)| *k == secret_key))
            .map(|(_, w)| &w.value);
        let agreed = self.state.agreed(key).cloned();
        let action = decide(&Case {
            key,
            winner,
            mine,
            agreed: agreed.as_ref(),
            mine_secret,
            winner_secret,
        });
        match (action, winner) {
            (Some(Action::Rename), Some(w)) => {
                // Keep both: this machine's profile moves aside (its directory and login go with it) and is
                // pushed under its new name next round; the vault's takes the name.
                let moved = local.move_aside(name, &self.state.label)?;
                self.outcome
                    .applied
                    .push(format!("{name} here was another account; kept as {moved}"));
                self.take(key, w, local)
            }
            (Some(Action::Apply), Some(w)) => self.take(key, w, local),
            (Some(Action::Agree), Some(w)) => {
                self.state.set_agreed(
                    key,
                    Agreed {
                        h: w.h.to_value(),
                        hash: hash_of(mine),
                    },
                );
                Ok(())
            }
            (Some(Action::Push), _) => {
                if let (Some(w), Some(a)) = (winner, &agreed)
                    && w.h.to_value() != a.h
                {
                    self.outcome.conflicts.push(key.to_owned());
                }
                let stamp = self.clock.tick((self.now)());
                self.own.record(key, mine, &stamp);
                self.state.set_agreed(
                    key,
                    Agreed {
                        h: stamp.to_value(),
                        hash: hash_of(mine),
                    },
                );
                self.outcome.pushed.push(key.to_owned());
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn take(&mut self, key: &str, winner: &Winner, local: &mut Local<'_>) -> Result<()> {
        let what = local.apply(key, &winner.value)?;
        self.state.set_agreed(
            key,
            Agreed {
                h: winner.h.to_value(),
                hash: hash_of(&winner.value),
            },
        );
        let from = self.machine_label(&winner.machine);
        self.outcome.applied.push(format!("{what} (from {from})"));
        Ok(())
    }
}

fn read_own_journal(home: &Home, state: &SyncState, vault_key: &Key) -> Result<Journal> {
    match std::fs::read_to_string(own_journal_path(home)) {
        Ok(text) => Ok(open_journal(&text, vault_key)?),
        Err(_) => Ok(Journal::empty(&state.machine, &state.label)),
    }
}

/// Every other machine's journal in the vault. One that does not open (a torn upload) is skipped
/// and named, so the others still sync; when none opens and the keyring says this machine's key is
/// not the vault's, the vault was erased and made again, which is said instead.
fn pull_journals(
    drive: &dyn Drive,
    files: &[DriveFile],
    state: &SyncState,
    vault_key: &Key,
) -> Result<Vec<Journal>> {
    let own_name = journal_name(&state.machine);
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    // Node's pattern is `^journal-.+\.json$`, case and all
    let others: Vec<&DriveFile> = files
        .iter()
        .filter(|f| {
            f.name.starts_with("journal-")
                && f.name.ends_with(".json")
                && f.name.len() > 13
                && f.name != own_name
        })
        .collect();
    let mut journals = Vec::new();
    for file in &others {
        let opened = drive
            .read(&file.id)
            .and_then(|text| open_journal(&text, vault_key).map_err(Into::into));
        match opened {
            Ok(journal) => journals.push(journal),
            Err(error) => {
                tracing::warn!(file = %file.name, %error, "a journal could not be read; skipped");
            }
        }
    }
    let unopened = others.len() - journals.len();
    if unopened > 0
        && unopened == others.len()
        && let Some(ring) = files.iter().find(|f| f.name == KEYRING_NAME)
    {
        let keyring: Value = serde_json::from_str(&drive.read(&ring.id)?).unwrap_or(Value::Null);
        if !keyring_opens(&keyring, vault_key) {
            return Err(SyncError::WrongVaultKey);
        }
    }
    Ok(journals)
}

/// Upload this machine's journal and keep the same bytes here.
fn push_journal(
    drive: &dyn Drive,
    files: &[DriveFile],
    mut own: Journal,
    vault_key: &Key,
    home: &Home,
    now: i64,
) -> Result<()> {
    own.compact(now);
    let text = seal_journal(&own, vault_key)?;
    crate::sync::drive::put(drive, files, &journal_name(&own.machine), &text)?;
    write_own(home, &text)
}

fn write_own(home: &Home, text: &str) -> Result<()> {
    let path = own_journal_path(home);
    crate::model::store::write_text_atomic(Path::new(&path), text, 0o600)
        .map_err(|e| SyncError::local(format!("could not keep {}: {e}", path.display())))
}

/// This machine's device key as a round reads it (for tests and `sync login`).
pub fn this_device(home: &Home, env: &Env) -> Result<DeviceKey> {
    device_key(&Secrets { home, env })
}

#[cfg(test)]
mod engine_tests;
