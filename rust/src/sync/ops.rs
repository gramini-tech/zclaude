//! What `sync on|off|now|approve|deny|status` do to this machine, once, for every
//! caller: the daemon's API handlers run these, and the command line runs the same
//! functions when the daemon is not up. The interactive parts (Google's consent page,
//! the passphrase, the confirmation) belong to the command line; what follows from
//! them is here.

use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::model::lock::{Lock, Policy};
use crate::model::time::now_ms;
use crate::sync::crypto::{Key, decode_key};
use crate::sync::devices::{
    Approval, Pending, approve, deny, device_key, leave_vault, list_devices, pending_requests,
};
use crate::sync::drive::Drive;
use crate::sync::engine::{Outcome, Round, sync_round};
use crate::sync::error::{Result, SyncError};
use crate::sync::google::{Auth, HttpDrive, load_client};
use crate::sync::local::Local;
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::services::{self, Job};
use crate::sync::state::{self, Fsm, FsmState, own_journal_path};
use crate::sync::watch::SIGNED_OUT_MESSAGE;

fn label() -> String {
    crate::model::router_state::hostname()
}

/// This machine's connection to its vault: the stored Google sign-in made into an authorised Drive client.
pub struct Connection {
    pub drive: HttpDrive,
    pub email: Option<String>,
}

/// The stored sign-in as a Drive, or `None` when the machine is not signed in.
pub fn connect(home: &Home, env: &Env) -> Result<Option<Connection>> {
    let Some(stored) = Secrets { home, env }.read(Secret::Google)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&stored).map_err(|_| {
        SyncError::local("the stored Google sign-in is not readable; run `cdeck sync on`")
    })?;
    let Some(refresh) = value.get("refreshToken").and_then(Value::as_str) else {
        return Ok(None);
    };
    let email = value
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let auth = Auth::new(refresh.to_owned(), load_client(home, env)?);
    Ok(Some(Connection {
        drive: HttpDrive::new(auth)?,
        email,
    }))
}

/// `sync status`: the sync record and nothing else. No secret is read and Drive is not asked,
/// so the editor can call it as often as it likes.
pub fn status(home: &Home) -> Result<Value> {
    let state = state::read(home, &label())?;
    Ok(json!({
        "enabled": state.is_on(),
        "state": state.fsm.state.as_str(),
        "email": state.email,
        "machine": { "id": state.machine, "label": state.label },
        "lastSync": state.last_sync,
        "lastError": state.last_error,
        "keys": state.applied.len(),
        "pending": state.pending,
        "conflicts": crate::sync::config::conflicts(home),
        "machines": state.devices.iter()
            .filter(|d| d.get("machine").and_then(Value::as_str) != Some(state.machine.as_str()))
            .collect::<Vec<_>>(),
    }))
}

/// One round on `drive`, as the watch and `sync now` run it.
pub fn round_on(drive: &dyn Drive, home: &Home, env: &Env) -> Result<Outcome> {
    let now = now_ms;
    let round = Round {
        home,
        env,
        now: &now,
        vault_key: None,
    };
    let outcome = sync_round(drive, &round, &mut Local::new(home, env));
    if matches!(outcome, Err(SyncError::Removed)) {
        off_with(home, env, OffOptions::default(), Some(drive), &|| {})?;
    }
    outcome
}

/// Connect and run one round; what the service area's job runs.
pub fn run_round(home: &Home, env: &Env) -> Result<Outcome> {
    let connection =
        connect(home, env)?.ok_or_else(|| SyncError::SignedOut("no sign-in is stored".into()))?;
    round_on(&connection.drive, home, env)
}

/// `sync now`: one round now, with the record kept honest about how it went.
pub fn now(home: &Home, env: &Env) -> Result<Outcome> {
    let connected = connect(home, env)?;
    now_with(
        home,
        env,
        connected.as_ref().map(|c| &c.drive as &dyn Drive),
    )
}

/// `sync now` on a given Drive (`None`: no sign-in is stored).
pub fn now_with(home: &Home, env: &Env, drive: Option<&dyn Drive>) -> Result<Outcome> {
    let record = state::read(home, &label())?;
    if !record.is_on() {
        return Err(SyncError::Off);
    }
    let finish = |outcome: Result<Outcome>| {
        // Sync is on, so its watch job belongs here: put back one that is missing or down.
        if let Err(why) = services::install(home, Job::Watch) {
            tracing::warn!(%why, "the background sync job is not running");
        }
        outcome
    };
    let Some(drive) = drive else {
        mark_signed_out(home, &record.fsm, SIGNED_OUT_MESSAGE)?;
        return finish(Err(SyncError::local(SIGNED_OUT_MESSAGE)));
    };
    let result = round_on(drive, home, env);
    if let Err(error) = &result {
        if error.is_signed_out() {
            mark_signed_out(home, &record.fsm, &error.to_string())?;
        } else if !error.is_passing() {
            let message = error.to_string();
            state::update(home, &label(), |s| s.last_error = Some(message))?;
        }
    }
    finish(result)
}

fn mark_signed_out(home: &Home, fsm: &Fsm, message: &str) -> Result<()> {
    let mut fsm = fsm.clone();
    fsm.state = FsmState::SignedOut;
    state::update(home, &label(), |s| {
        s.fsm = fsm;
        s.last_error = Some(message.to_owned());
    })?;
    Ok(())
}

/// What turning sync on came to.
#[derive(Debug)]
pub struct Enabled {
    pub outcome: Result<Outcome>,
    /// `Ok` when the watch job is installed; else why not.
    pub service: std::result::Result<(), String>,
    pub machine: String,
    pub label: String,
}

/// The end of `sync on`, after the person signed in and this machine holds the vault key: a new
/// session (a running watch sees it and starts again), the first round, and the watch job. The job
/// goes in even when the round fails: sync is on from here, and the watch is what retries.
pub fn enable(home: &Home, env: &Env, email: Option<&str>) -> Result<Enabled> {
    let connection = connect(home, env)?.ok_or_else(|| {
        SyncError::local("this machine is not signed in to Google; run `cdeck sync on`")
    })?;
    enable_with(
        home,
        env,
        &connection.drive,
        email.or(connection.email.as_deref()),
    )
}

/// [`enable`] on a given Drive.
pub fn enable_with(
    home: &Home,
    env: &Env,
    drive: &dyn Drive,
    email: Option<&str>,
) -> Result<Enabled> {
    let session = crate::sync::crypto::random_uuid()?;
    let record = state::update(home, &label(), |s| {
        s.email = email.map(str::to_owned);
        s.session = Some(session);
        s.fsm = Fsm {
            state: FsmState::Idle,
            ..Fsm::fresh()
        };
    })?;
    let outcome = round_on(drive, home, env);
    let service = services::install(home, Job::Watch);
    Ok(Enabled {
        outcome,
        service,
        machine: record.machine,
        label: record.label,
    })
}

/// What `sync off` was asked to do in Drive.
#[derive(Debug, Clone, Copy, Default)]
pub struct OffOptions {
    /// Delete the whole vault from Drive, for every machine.
    pub erase: bool,
    /// Also delete this machine's journal from the vault.
    pub forget: bool,
    /// The person confirmed an erase.
    pub yes: bool,
}

#[derive(Debug, Default)]
pub struct Left {
    pub warnings: Vec<String>,
    pub erased: bool,
    pub journal_deleted: bool,
}

/// `sync off`: this machine leaves the vault. In Drive it loses its device record, request and
/// grant, and with `forget` its journal (with `erase`, everything); here it loses the sign-in, the
/// vault key, the device key, its local journal and every field of its record, so nothing is left
/// that a later `sync on` could upload again. The machine gets a new id.
pub fn off(home: &Home, env: &Env, options: OffOptions) -> Result<Left> {
    let connected = connect(home, env)?;
    let revoke = || {
        if let Some(c) = &connected {
            c.drive.auth().revoke();
        }
    };
    off_with(
        home,
        env,
        options,
        connected.as_ref().map(|c| &c.drive as &dyn Drive),
        &revoke,
    )
}

/// [`off`] on a given Drive (`None`: not signed in); `revoke` signs the sign-in out at Google.
pub fn off_with(
    home: &Home,
    env: &Env,
    options: OffOptions,
    drive: Option<&dyn Drive>,
    revoke: &dyn Fn(),
) -> Result<Left> {
    if options.erase && !options.yes {
        return Err(SyncError::local(
            "Erasing the vault for every machine needs --yes.",
        ));
    }
    let lock = Lock::acquire(&state::lock_path(home), Policy::SYNC).map_err(|_| SyncError::Busy)?;
    let record = state::read(home, &label())?;
    let mut left = Left::default();
    match drive {
        None if options.forget || options.erase => left.warnings.push(
            "This machine is not signed in, so nothing can be deleted from Drive; its journal, if any, stays there.".into(),
        ),
        None => {}
        Some(drive) => {
            let files = drive.list()?;
            if options.erase {
                for file in &files {
                    drive.remove(&file.id)?;
                }
                left.erased = true;
            } else {
                let gone = leave_vault(drive, &record.machine, options.forget, Some(&files))?;
                left.journal_deleted = options.forget && gone > 0;
            }
            revoke();
        }
    }
    let secrets = Secrets { home, env };
    for which in [Secret::Google, Secret::Vault, Secret::Device] {
        let _ = secrets.remove(which);
    }
    let _ = std::fs::remove_file(own_journal_path(home));
    crate::link::book::forget(home);
    let fresh = crate::sync::crypto::random_uuid()?;
    state::update(home, &label(), |s| s.reset(fresh))?;
    drop(lock);
    for job in [Job::Watch, Job::Keys] {
        if let Err(why) = services::uninstall(home, job) {
            tracing::warn!(%why, "a sync job was not removed");
        }
    }
    Ok(left)
}

/// The vault key and Drive of a machine already syncing.
fn in_vault(home: &Home, env: &Env) -> Result<(Connection, Key)> {
    let connected = connect(home, env)?;
    let stored = Secrets { home, env }.read(Secret::Vault).ok().flatten();
    match (connected, stored) {
        (Some(connection), Some(stored)) => Ok((connection, decode_key(&stored)?)),
        _ => Err(SyncError::local(
            "This machine is not syncing, so it cannot approve another.",
        )),
    }
}

/// The join requests standing in the vault now, newest first.
pub fn requests(home: &Home, env: &Env) -> Result<Vec<Pending>> {
    let (connection, _) = in_vault(home, env)?;
    requests_with(home, &connection.drive)
}

pub fn requests_with(home: &Home, drive: &dyn Drive) -> Result<Vec<Pending>> {
    let record = state::read(home, &label())?;
    pending_requests(drive, Some(&record.machine), now_ms(), None)
}

/// What approving came to.
#[derive(Debug)]
pub enum Approved {
    /// No machine is asking (or none by that name).
    Nobody,
    /// More than one is asking and none was named.
    Several(Vec<Pending>),
    Done(Approval, Pending),
}

/// Give a machine that asked to join the vault key. `wanted` names it (its id or label); `request_id`,
/// when given, is the request whose code the person compared, refused as `Changed` if the machine asked again.
pub fn approve_request(
    home: &Home,
    env: &Env,
    wanted: Option<&str>,
    request_id: Option<&str>,
) -> Result<Approved> {
    let (connection, vault_key) = in_vault(home, env)?;
    approve_with(home, &connection.drive, &vault_key, wanted, request_id)
}

pub fn approve_with(
    home: &Home,
    drive: &dyn Drive,
    vault_key: &Key,
    wanted: Option<&str>,
    request_id: Option<&str>,
) -> Result<Approved> {
    let waiting = requests_with(home, drive)?;
    let request = match wanted {
        Some(name) => waiting
            .iter()
            .find(|p| p.machine == name || p.label == name),
        None if waiting.len() > 1 => return Ok(Approved::Several(waiting)),
        None => waiting.first(),
    };
    let Some(request) = request.cloned() else {
        return Ok(Approved::Nobody);
    };
    if request_id.is_some_and(|id| id != request.request_id) {
        return Ok(Approved::Done(Approval::Changed, request));
    }
    let answer = approve(drive, &request, vault_key, now_ms())?;
    if answer == Approval::Granted {
        tracing::info!(machine = %request.machine, label = %request.label, "join approved");
    }
    Ok(Approved::Done(answer, request))
}

/// Refuse a request, so that machine stops waiting. Whether there was one.
pub fn deny_request(home: &Home, env: &Env, machine: &str) -> Result<bool> {
    let (connection, _) = in_vault(home, env)?;
    deny(&connection.drive, machine)
}

/// Remove another machine, named by its label or id, from the vault: from this machine's next look
/// on, and from every other one's next round, nobody talks to it, and it stops syncing itself.
/// The label of what was removed, or `None` when there is no such machine.
pub fn remove_machine(home: &Home, env: &Env, wanted: &str) -> Result<Option<String>> {
    let (connection, vault_key) = in_vault(home, env)?;
    remove_machine_with(home, &connection.drive, &vault_key, wanted)
}

pub fn remove_machine_with(
    home: &Home,
    drive: &dyn Drive,
    vault_key: &Key,
    wanted: &str,
) -> Result<Option<String>> {
    let _lock =
        Lock::acquire(&state::lock_path(home), Policy::SYNC).map_err(|_| SyncError::Busy)?;
    let me = state::read(home, &label())?.machine;
    let files = drive.list()?;
    let devices = list_devices(drive, Some(&files))?;
    let called: Vec<_> = devices
        .iter()
        .filter(|d| d.machine == wanted || d.label.eq_ignore_ascii_case(wanted))
        .collect();
    let device = match called.as_slice() {
        [] => return Ok(None),
        [one] => one,
        _ => {
            return Err(SyncError::local(format!(
                "More than one machine is called {wanted}; name it by its id (`cdeck machines --json`)."
            )));
        }
    };
    if device.machine == me {
        return Err(SyncError::local(
            "That is this machine. `cdeck sync off` takes it out of the vault.",
        ));
    }
    crate::link::book::remove(drive, &files, home, vault_key, &device.machine)?;
    tracing::info!(machine = %device.machine, "removed from the vault");
    Ok(Some(device.label.clone()))
}

/// Every machine the vault records, for `sync login` to offer; and this machine's device key.
pub fn vault_devices(
    home: &Home,
    env: &Env,
) -> Result<(Connection, Vec<crate::sync::devices::Device>)> {
    let connection = connect(home, env)?.ok_or_else(|| {
        SyncError::local("This machine is signed out of Google. `cdeck sync on` signs it in again.")
    })?;
    let record = state::read(home, &label())?;
    let devices = list_devices(&connection.drive, None)?
        .into_iter()
        .filter(|d| d.machine != record.machine)
        .collect();
    Ok((connection, devices))
}

/// This machine's device key (made on first use).
pub fn this_machine_key(home: &Home, env: &Env) -> Result<crate::sync::crypto::DeviceKey> {
    device_key(&Secrets { home, env })
}

#[cfg(test)]
mod ops_tests;
