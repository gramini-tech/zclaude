//! Changing the accounts as this machine has them: their names here, their folders, what Claude
//! Code keeps of them. What the fleet's store has under their names is not touched by this.

use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use super::create::{delete_profile, save_registry};
use super::store::{patch_state, read_state};
use super::{probe, shadow, support};
use crate::model::active::Accounts;
use crate::model::api::Call;
use crate::model::env::Env;
use crate::model::paths::{Home, claude_credential_service};
use crate::model::registry::{Profile, Registry};

static ALONE: Mutex<()> = Mutex::new(());

/// Held by whoever reads the registry to write it back: nobody else in this program does meanwhile.
pub fn alone() -> MutexGuard<'static, ()> {
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The same for a call that changes an account. A sign-in and a check take as long as a person or a
/// provider does, and nothing else waits for those.
pub fn alone_for(call: &Call) -> Option<MutexGuard<'static, ()>> {
    let segments = call.segments();
    let is_long = ["login", "check", "prepare"].map(Some);
    let changes = call.method != "GET"
        && ["profiles", "roles"].contains(segments.first().unwrap_or(&""))
        && !is_long.contains(&segments.get(2).copied());
    changes.then(alone)
}

/// The sessions that run on an account now.
#[must_use]
pub fn running_on(home: &Home, name: &str) -> Vec<u32> {
    let sessions = crate::model::sessions::read_sessions(home);
    let alive = crate::model::sessions::running(&sessions);
    let on_it = sessions.iter().zip(&alive);
    let on_it = on_it.filter(|(session, running)| session.profile == name && **running);
    on_it.map(|(session, _)| session.pid).collect()
}

/// Give accounts other names, each `(from, to)`; two may change theirs with each other. The folders
/// stay where they are. The choice of an account, for this machine or a folder, goes along.
///
/// # Errors
///
/// The registry was not written: nothing has another name.
pub fn call_them(
    home: &Home,
    registry: &mut Registry,
    names: &[(String, String)],
) -> io::Result<()> {
    // No account can have a name with a space in it.
    let between = |n: usize| format!(" {n}");
    for (n, (from, _)) in names.iter().enumerate() {
        let _ = registry.rename(from, &between(n));
    }
    for (n, (_, to)) in names.iter().enumerate() {
        let _ = registry.rename(&between(n), to);
    }
    save_registry(home, registry)?;
    if let Err(why) = chosen_by_new_names(home, names) {
        tracing::warn!(target: "profile", %why, "a choice still names an account as it was called");
    }
    Ok(())
}

fn chosen_by_new_names(home: &Home, names: &[(String, String)]) -> io::Result<()> {
    let now = |name: &str| {
        let to = names.iter().find(|(from, _)| from == name);
        to.map(|(_, to)| to.clone())
    };
    let before = Accounts::read(home, &support::cwd());
    let mut chosen = before.clone();
    let of_folders = chosen.pins.iter_mut().map(|(_, account)| account);
    for account in of_folders.chain([&mut chosen.active]) {
        if let Some(name) = now(account) {
            *account = name;
        }
    }
    if chosen != before {
        chosen.save(home)?;
    }
    let state = read_state(home);
    let last = state.get("lastProfile").and_then(Value::as_str);
    match last.and_then(now) {
        Some(name) => patch_state(home, &json!({ "lastProfile": name })),
        None => Ok(()),
    }
}

/// What went with an account.
pub struct Removed {
    /// Its folder, if it had one.
    pub root: Option<PathBuf>,
    /// Claude Code's own login was in the system's store.
    pub had_login: bool,
    /// The name of that item.
    pub service: Option<String>,
}

/// Remove an account from this machine: its folder, and what the system's store has for that.
///
/// # Errors
///
/// The folder or the registry was not written.
pub fn remove(
    home: &Home,
    env: &Env,
    registry: &mut Registry,
    record: &Profile,
) -> io::Result<Removed> {
    let kc = support::keychain();
    let had_login = record.dir().is_some_and(|dir| {
        shadow::forget(home, dir, env, &kc);
        probe::forget_credential(dir, env, &kc)
    });
    let service = record.dir().map(|dir| claude_credential_service(Some(dir)));
    let root = delete_profile(home, registry, record)?.root;
    Ok(Removed {
        root,
        had_login,
        service,
    })
}
