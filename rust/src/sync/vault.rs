//! The vault key: how a machine comes to hold it, once (src/sync/vault.js).
//!
//! A machine that already holds the key that opens the vault keeps it. A vault
//! that does not exist yet is created here, and only here: the keyring is
//! uploaded, then the folder is listed, and where two first machines uploaded one
//! at the same moment the keyring created first is the vault (Drive has no
//! create-only write, so a file's creation time decides); the other machine
//! removes its own and joins like any other. A machine without the key joins by
//! approval from a machine in the vault, or with the recovery passphrase while it waits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::model::collate::locale_compare;
use crate::model::time::iso;
use crate::sync::crypto::{DeviceKey, Key, create_keyring, decode_key, keyring_opens};
use crate::sync::devices::{
    JoinRequest, Me, Pace, WaitEnd, request_join, wait_for_grant, withdraw,
};
use crate::sync::drive::{Drive, DriveFile};
use crate::sync::error::{Result, SyncError};

pub const KEYRING_NAME: &str = "keyring.json";

/// Keyrings oldest first; of two made in the same instant, the lower id.
#[must_use]
pub fn oldest_first(a: &DriveFile, b: &DriveFile) -> std::cmp::Ordering {
    locale_compare(&a.created_time, &b.created_time).then_with(|| a.id.cmp(&b.id))
}

/// Make the vault, only if nobody else just did: upload a new keyring, list the folder,
/// and keep the key only when ours is the oldest keyring there.
pub fn create_vault(drive: &dyn Drive, passphrase: &str, now: i64) -> Result<(Key, bool)> {
    let (keyring, vault_key) = create_keyring(passphrase, &iso(now))?;
    let id = drive.create(KEYRING_NAME, &keyring.to_string())?;
    let mut rings: Vec<DriveFile> = drive
        .list()?
        .into_iter()
        .filter(|f| f.name == KEYRING_NAME)
        .collect();
    rings.sort_by(oldest_first);
    if rings.first().is_some_and(|r| r.id == id) {
        return Ok((vault_key, true));
    }
    let _ = drive.remove(&id);
    Ok((vault_key, false))
}

/// What the person is asked while a machine gets its key. Two real implementations
/// (the terminal and the editor's JSON-line channel).
pub trait Ask: Send {
    /// A new recovery passphrase (the first machine), chosen and confirmed.
    fn new_passphrase(&mut self) -> Result<String>;
    /// Told when the request is published; `can_type` says whether the recovery passphrase is offered.
    fn joining(&mut self, request: &JoinRequest, me: &Me, can_type: bool);
    /// The recovery passphrase opening `keyring`, or `None` when `abort` fired or the person declined.
    fn recovery(&mut self, keyring: &Value, abort: &AtomicBool) -> Result<Option<Key>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The key this machine holds opens the vault in Drive.
    Kept,
    /// There was no vault; this machine made it.
    Created,
    /// A machine in the vault approved this one's request.
    Approved,
    /// The recovery passphrase opened the keyring.
    Recovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Refused,
    Expired,
    Aborted,
}

#[derive(Debug)]
pub struct Obtained {
    pub key: std::result::Result<(Key, How), Why>,
    /// Whether a vault was in Drive before the call; a machine that finds none, does not create it
    /// and still joins lost the race to create it.
    pub existed: bool,
}

/// Everything `obtain_vault_key` needs besides the Drive and the person.
pub struct Joining<'a> {
    pub stored: Option<&'a str>,
    pub me: &'a Me,
    pub device: &'a DeviceKey,
    /// Set by the person stopping (Ctrl-C): the request is withdrawn.
    pub abort: &'a AtomicBool,
    pub now: &'a (dyn Fn() -> i64 + Sync),
    /// Sleep in small steps; false when `stop` fired meanwhile.
    pub sleep: &'a (dyn Fn(u64, &AtomicBool) -> bool + Sync),
}

/// This machine's vault key (see the module docs). Nothing of a failed request is left in the folder.
pub fn obtain_vault_key(
    drive: &dyn Drive,
    ask: &mut dyn Ask,
    join: &Joining<'_>,
) -> Result<Obtained> {
    let ring = drive.list()?.into_iter().find(|f| f.name == KEYRING_NAME);
    let existed = ring.is_some();
    let read_ring = |file: &DriveFile| -> Result<Value> {
        serde_json::from_str(&drive.read(&file.id)?)
            .map_err(|_| SyncError::local("the keyring in Drive is not JSON"))
    };
    if let (Some(stored), Some(file)) = (join.stored, &ring) {
        let key = decode_key(stored)?;
        if keyring_opens(&read_ring(file)?, &key) {
            return Ok(Obtained {
                key: Ok((key, How::Kept)),
                existed,
            });
        }
    }
    let keyring = if let Some(file) = &ring {
        read_ring(file)?
    } else {
        let passphrase = ask.new_passphrase()?;
        let (key, won) = create_vault(drive, &passphrase, (join.now)())?;
        if won {
            return Ok(Obtained {
                key: Ok((key, How::Created)),
                existed: false,
            });
        }
        // Another machine made the vault a moment earlier; its passphrase is the one.
        let theirs = drive
            .list()?
            .into_iter()
            .find(|f| f.name == KEYRING_NAME)
            .ok_or_else(|| {
                SyncError::local("the vault disappeared while this machine joined it")
            })?;
        read_ring(&theirs)?
    };
    // After a lost race there is nothing the passphrase could open here.
    let key = join_vault(drive, ask, join, &keyring, existed)?;
    Ok(Obtained { key, existed })
}

type Joined = std::result::Result<(Key, How), Why>;

/// Ask to join, then take whichever comes first: the approval or the passphrase.
fn join_vault(
    drive: &dyn Drive,
    ask: &mut dyn Ask,
    join: &Joining<'_>,
    keyring: &Value,
    can_type: bool,
) -> Result<Joined> {
    let request = request_join(drive, join.me, (join.now)())?;
    ask.joining(&request, join.me, can_type);
    // Stops both ways in: set once either has a key or failed, or the person stopped.
    let done = AtomicBool::new(false);
    let typed: Mutex<Option<Result<Option<Key>>>> = Mutex::new(None);
    let sleep = |ms: u64| (join.sleep)(ms, &done) && !join.abort.load(Ordering::Relaxed);
    let pace = Pace {
        now: join.now,
        sleep: &sleep,
    };
    let granted = std::thread::scope(|scope| {
        if can_type {
            let (done, typed) = (&done, &typed);
            scope.spawn(move || {
                let outcome = ask.recovery(keyring, done);
                if !matches!(outcome, Ok(None)) {
                    done.store(true, Ordering::Relaxed);
                }
                *typed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(outcome);
            });
        }
        let granted = wait_for_grant(drive, &join.me.machine, join.device, &request, &pace);
        done.store(true, Ordering::Relaxed);
        granted
    });
    let typed = typed
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Ok(WaitEnd::Granted(key)) = granted {
        withdraw(drive, &join.me.machine, None)?;
        return Ok(Ok((key, How::Approved)));
    }
    match typed {
        Some(Ok(Some(key))) => {
            withdraw(drive, &join.me.machine, None)?;
            Ok(Ok((key, How::Recovered)))
        }
        Some(Err(failure)) => {
            withdraw(drive, &join.me.machine, None)?;
            Err(failure)
        }
        _ => {
            if join.abort.load(Ordering::Relaxed) {
                withdraw(drive, &join.me.machine, None)?;
                return Ok(Err(Why::Aborted));
            }
            match granted? {
                WaitEnd::Expired => Ok(Err(Why::Expired)),
                WaitEnd::Aborted => Ok(Err(Why::Aborted)),
                _ => Ok(Err(Why::Refused)),
            }
        }
    }
}

#[cfg(test)]
mod vault_tests;
