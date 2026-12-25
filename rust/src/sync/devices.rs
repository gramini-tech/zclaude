//! How a machine joins a vault without a passphrase: a machine already in it
//! approves it (src/sync/devices.js).
//!
//! The joining machine makes its device key and writes `request-<machine>.json`
//! with its public key and a one-time request id; a machine in the vault sees it
//! (its watch, or `sync approve`), the person compares the code on both screens,
//! and the approver removes the request, then writes `grant-<machine>.json`: the
//! vault key sealed to the request's public key. The joiner opens the grant with
//! its private key and removes every grant and request file. A request lives
//! 15 minutes and its grant ends when the request would have: one approval, one use.

use serde_json::{Value, json};

use crate::sync::crypto::{
    CryptoError, DeviceKey, Grant, Key, create_device_key, device_code, open_from_device,
    random_uuid, seal_to_device,
};
use crate::sync::drive::{Drive, DriveFile, body_of, put};
use crate::sync::error::{Result, SyncError};
use crate::sync::secrets::{Secret, Secrets};

/// How long a join request, and with it its grant, stands.
pub const REQUEST_TTL_MS: i64 = 15 * 60_000;
/// How soon a waiting machine looks again for its grant, and the longest its wait comes to be.
pub const GRANT_POLL_MS: u64 = 3000;
pub const GRANT_POLL_MAX_MS: u64 = 30_000;
/// Looks in a row that may miss the request before its absence is read as a refusal.
const MISSING_TO_REFUSE: u32 = 2;

#[must_use]
pub fn request_name(machine: &str) -> String {
    format!("request-{machine}.json")
}

#[must_use]
pub fn grant_name(machine: &str) -> String {
    format!("grant-{machine}.json")
}

#[must_use]
pub fn device_name(machine: &str) -> String {
    format!("device-{machine}.json")
}

/// This machine as the vault names it.
#[derive(Debug, Clone)]
pub struct Me {
    pub machine: String,
    pub label: String,
    pub public_key: String,
}

/// This machine's device key, if it has one.
pub fn stored_key(secrets: &Secrets<'_>) -> Result<Option<DeviceKey>> {
    let Some(stored) = secrets.read(Secret::Device)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&stored).unwrap_or_default();
    let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
    Ok(text("publicKey")
        .zip(text("privateKey"))
        .map(|(public_key, private_key)| DeviceKey {
            public_key,
            private_key,
        }))
}

/// This machine's device key, made on first use and kept in its own secret store.
pub fn device_key(secrets: &Secrets<'_>) -> Result<DeviceKey> {
    if let Ok(Some(stored)) = stored_key(secrets) {
        return Ok(stored);
    }
    let made = create_device_key()?;
    let text = json!({ "publicKey": made.public_key, "privateKey": made.private_key }).to_string();
    secrets.write(Secret::Device, &text)?;
    Ok(made)
}

/// A join request standing in the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub machine: String,
    pub label: String,
    pub public_key: String,
    pub code: String,
    pub at: i64,
    pub request_id: String,
}

/// What a joining machine published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequest {
    pub code: String,
    pub request_id: String,
    pub at: i64,
}

/// Ask to join: publish this machine's request under a fresh request id.
pub fn request_join(drive: &dyn Drive, me: &Me, now: i64) -> Result<JoinRequest> {
    let request_id = random_uuid()?;
    let body = json!({
        "v": 1, "machine": me.machine, "label": me.label, "publicKey": me.public_key,
        "at": now, "requestId": request_id,
    });
    put(
        drive,
        &drive.list()?,
        &request_name(&me.machine),
        &body.to_string(),
    )?;
    Ok(JoinRequest {
        code: device_code(&me.public_key),
        request_id,
        at: now,
    })
}

/// Remove this machine's request and grant files; how many went.
pub fn withdraw(drive: &dyn Drive, machine: &str, files: Option<&[DriveFile]>) -> Result<usize> {
    let listed;
    let files = if let Some(files) = files {
        files
    } else {
        listed = drive.list()?;
        &listed
    };
    let mine: Vec<_> = files
        .iter()
        .filter(|f| f.name == request_name(machine) || f.name == grant_name(machine))
        .collect();
    for file in &mine {
        let _ = drive.remove(&file.id);
    }
    Ok(mine.len())
}

fn matches_prefix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(|id| !id.is_empty())
}

/// The join requests standing in the vault, newest first, other than `me`'s. An expired
/// request, and an expired grant (one its machine never collected), is removed as found.
pub fn pending_requests(
    drive: &dyn Drive,
    me: Option<&str>,
    now: i64,
    files: Option<&[DriveFile]>,
) -> Result<Vec<Pending>> {
    let listed;
    let files = if let Some(files) = files {
        files
    } else {
        listed = drive.list()?;
        &listed
    };
    let mut out = Vec::new();
    for file in files {
        if matches_prefix(&file.name, "grant-") {
            let live = body_of(drive, file)
                .and_then(|g| g.get("expiresAt").and_then(Value::as_i64))
                .is_some_and(|expires| expires > now);
            if !live {
                let _ = drive.remove(&file.id);
            }
            continue;
        }
        if !matches_prefix(&file.name, "request-")
            || me.is_some_and(|m| file.name == request_name(m))
        {
            continue;
        }
        let body = body_of(drive, file);
        let text = |n: &str| body.as_ref().and_then(|b| b.get(n)).and_then(Value::as_str);
        let at = body
            .as_ref()
            .and_then(|b| b.get("at"))
            .and_then(Value::as_i64);
        let (Some(public_key), Some(request_id), Some(at)) =
            (text("publicKey"), text("requestId"), at)
        else {
            let _ = drive.remove(&file.id);
            continue;
        };
        if now - at > REQUEST_TTL_MS {
            let _ = drive.remove(&file.id);
            continue;
        }
        let machine = text("machine").unwrap_or_default().to_owned();
        out.push(Pending {
            label: text("label")
                .filter(|l| !l.is_empty())
                .unwrap_or(&machine)
                .to_owned(),
            machine,
            public_key: public_key.to_owned(),
            code: device_code(public_key),
            at,
            request_id: request_id.to_owned(),
        });
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.at));
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Granted,
    Already,
    Gone,
    Changed,
    Expired,
}

/// Approve a request: take the request away (so it is approved once), then seal the
/// vault key to its public key. The request is read again first, and is refused when
/// it is not the one whose code was compared, or has expired.
pub fn approve(
    drive: &dyn Drive,
    request: &Pending,
    vault_key: &Key,
    now: i64,
) -> Result<Approval> {
    let files = drive.list()?;
    let name = grant_name(&request.machine);
    if files.iter().any(|f| f.name == name) {
        return Ok(Approval::Already);
    }
    let asking = files
        .iter()
        .find(|f| f.name == request_name(&request.machine));
    let Some((asking, body)) = asking.and_then(|f| body_of(drive, f).map(|b| (f, b))) else {
        return Ok(Approval::Gone);
    };
    let text = |n: &str| body.get(n).and_then(Value::as_str).unwrap_or_default();
    if text("publicKey") != request.public_key || text("requestId") != request.request_id {
        return Ok(Approval::Changed);
    }
    let at = body.get("at").and_then(Value::as_i64).unwrap_or(0);
    if now - at > REQUEST_TTL_MS {
        let _ = drive.remove(&asking.id);
        return Ok(Approval::Expired);
    }
    let _ = drive.remove(&asking.id);
    let grant = seal_to_device(vault_key, text("publicKey"), &name)?;
    let record = json!({
        "v": 1,
        "machine": text("machine"),
        "requestId": text("requestId"),
        "at": now,
        "expiresAt": at + REQUEST_TTL_MS,
        "ephemeral": grant.ephemeral,
        "sealed": grant.sealed.to_value(),
    });
    put(drive, &files, &name, &record.to_string())?;
    Ok(Approval::Granted)
}

/// Refuse a request: remove it, so the joining machine stops waiting for an answer that will not come.
pub fn deny(drive: &dyn Drive, machine: &str) -> Result<bool> {
    Ok(withdraw(drive, machine, None)? > 0)
}

/// Why a wait for a grant ended.
#[derive(Debug, PartialEq, Eq)]
pub enum WaitEnd {
    Granted(Key),
    /// The request went with no grant for it.
    Refused,
    /// The request's time ran out; it was removed.
    Expired,
    /// The wait was cancelled (the passphrase got there first, or the person stopped).
    Aborted,
}

/// Time and waiting, injected so the waits are tested without sleeping.
pub struct Pace<'a> {
    pub now: &'a dyn Fn() -> i64,
    /// Sleep this many milliseconds; false when the wait was aborted meanwhile.
    pub sleep: &'a dyn Fn(u64) -> bool,
}

/// Wait for the grant of one request, opening it when it comes, and tidy up. The
/// wait doubles from [`GRANT_POLL_MS`] to [`GRANT_POLL_MAX_MS`] and ends with the request.
pub fn wait_for_grant(
    drive: &dyn Drive,
    machine: &str,
    device: &DeviceKey,
    request: &JoinRequest,
    pace: &Pace<'_>,
) -> Result<WaitEnd> {
    let expires = request.at + REQUEST_TTL_MS;
    let mut wait = GRANT_POLL_MS;
    let mut missing = 0;
    loop {
        if (pace.now)() >= expires {
            withdraw(drive, machine, None)?;
            return Ok(WaitEnd::Expired);
        }
        let files = drive.list()?;
        let mut vault_key = None;
        // Every grant file of this machine goes, the one that opens and any a second approver wrote.
        for grant in files.iter().filter(|f| f.name == grant_name(machine)) {
            let body = body_of(drive, grant);
            let _ = drive.remove(&grant.id);
            if let Some(body) = body.filter(|b| {
                vault_key.is_none()
                    && b.get("v").and_then(Value::as_i64) == Some(1)
                    && b.get("requestId").and_then(Value::as_str)
                        == Some(request.request_id.as_str())
            }) {
                vault_key = open_grant(&body, device, machine)?;
            }
        }
        if let Some(key) = vault_key {
            withdraw(drive, machine, Some(&files))?;
            return Ok(WaitEnd::Granted(key));
        }
        // The approver takes the request away before it writes the grant, so one look without it says nothing yet.
        if files.iter().all(|f| f.name != request_name(machine)) {
            missing += 1;
            if missing >= MISSING_TO_REFUSE {
                return Ok(WaitEnd::Refused);
            }
        }
        if !(pace.sleep)(wait) {
            return Ok(WaitEnd::Aborted);
        }
        wait = GRANT_POLL_MAX_MS.min(wait * 2);
    }
}

fn open_grant(body: &Value, device: &DeviceKey, machine: &str) -> Result<Option<Key>> {
    match open_from_device(&Grant::from_value(body), device, &grant_name(machine)) {
        Ok(key) => Ok(Some(key)),
        Err(CryptoError::BadCiphertext(_)) => Ok(None),
        Err(other) => Err(SyncError::Crypto(other)),
    }
}

/// Take this machine's files out of the vault: its device record, its request and grant,
/// and with `journal` its journal. How many were removed.
pub fn leave_vault(
    drive: &dyn Drive,
    machine: &str,
    journal: bool,
    files: Option<&[DriveFile]>,
) -> Result<usize> {
    let listed;
    let files = if let Some(files) = files {
        files
    } else {
        listed = drive.list()?;
        &listed
    };
    let mut names = vec![
        device_name(machine),
        request_name(machine),
        grant_name(machine),
    ];
    if journal {
        names.push(crate::sync::journal::journal_name(machine));
    }
    names.extend(crate::link::book::names_of(machine));
    let mine: Vec<_> = files.iter().filter(|f| names.contains(&f.name)).collect();
    for file in &mine {
        let _ = drive.remove(&file.id);
    }
    Ok(mine.len())
}

/// A machine recorded in the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub machine: String,
    pub label: String,
    pub public_key: String,
    pub at: i64,
}

/// Every machine recorded in the vault, newest record first.
pub fn list_devices(drive: &dyn Drive, files: Option<&[DriveFile]>) -> Result<Vec<Device>> {
    let listed;
    let files = if let Some(files) = files {
        files
    } else {
        listed = drive.list()?;
        &listed
    };
    let mut devices: Vec<Device> = files
        .iter()
        .filter(|f| f.name.starts_with("device-"))
        .filter_map(|f| body_of(drive, f))
        .filter_map(|b| {
            let text = |n: &str| b.get(n).and_then(Value::as_str).filter(|s| !s.is_empty());
            let machine = text("machine")?;
            Some(Device {
                machine: machine.to_owned(),
                label: text("label").unwrap_or(machine).to_owned(),
                public_key: text("publicKey")?.to_owned(),
                at: b.get("at").and_then(Value::as_i64).unwrap_or(0),
            })
        })
        .collect();
    devices.sort_by_key(|d| std::cmp::Reverse(d.at));
    Ok(devices)
}

/// This machine's own record, put right: written under the id it answers to when missing or
/// holding another key; the ids it once had under the same device key are returned, so their
/// logins are taken as its own and their records removed.
pub fn reconcile_device(
    drive: &dyn Drive,
    files: &[DriveFile],
    me: &Me,
    now: i64,
) -> Result<Vec<String>> {
    let records = list_devices(drive, Some(files))?;
    if !records
        .iter()
        .any(|d| d.machine == me.machine && d.public_key == me.public_key)
    {
        publish_device(drive, me, now)?;
    }
    Ok(records
        .into_iter()
        .filter(|d| d.public_key == me.public_key && d.machine != me.machine)
        .map(|d| d.machine)
        .collect())
}

/// Remove these machines' records from the vault.
pub fn forget_devices(drive: &dyn Drive, files: &[DriveFile], machines: &[String]) {
    for machine in machines {
        if let Some(file) = files.iter().find(|f| f.name == device_name(machine)) {
            let _ = drive.remove(&file.id);
        }
    }
}

/// Record this machine in the vault: its label and public key, so `sync status` can name every machine.
pub fn publish_device(drive: &dyn Drive, me: &Me, now: i64) -> Result<()> {
    let files = drive.list()?;
    let record = json!({
        "v": 1, "machine": me.machine, "label": me.label, "publicKey": me.public_key, "at": now,
    });
    put(
        drive,
        &files,
        &device_name(&me.machine),
        &record.to_string(),
    )?;
    withdraw(drive, &me.machine, Some(&files))?;
    Ok(())
}

#[cfg(test)]
mod devices_tests;
