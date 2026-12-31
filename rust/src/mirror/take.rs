//! Making this machine have what the store has.

use std::path::Path;

use serde_json::{Map, Value};

use super::here::Folders;
use super::servers;
use crate::accounts::{change, login_flow, record, support};
use crate::fleet::entries::{Key, Kind};
use crate::model::active::{self, AUTO_ACCOUNT, DEFAULT_ACCOUNT};
use crate::model::api::Ctx;
use crate::model::registry::Profile;
use crate::model::route_table::RouteTable;
use crate::model::time::{iso, now_ms};

/// Why something is not here yet.
#[derive(Debug, PartialEq, Eq)]
pub enum Later {
    /// Its folder or its account is not on this machine.
    Waits,
    /// Something is in the way, in words for the person.
    Hindered(String),
}

type Taken = Result<(), Later>;

fn hindered(why: impl std::fmt::Display) -> Later {
    Later::Hindered(why.to_string())
}

/// Make what this machine has at `key` the `value` of the store; `null`: nothing.
///
/// # Errors
///
/// It is not here yet, and is tried again.
pub fn take(ctx: &Ctx<'_>, folders: &Folders, key: &Key, value: &Value) -> Taken {
    match key.kind {
        Kind::Profile => account(ctx, &key.name, value.as_object()),
        Kind::Router => value.as_object().map_or(Ok(()), |routes| {
            RouteTable::write_value(ctx.home, routes).map_err(hindered)
        }),
        Kind::Active => {
            let name = known(ctx, value.as_str().unwrap_or(DEFAULT_ACCOUNT))?;
            let set = active::set_active(ctx.home, name, &iso(now_ms()), &support::cwd());
            set.map(|_| ()).map_err(hindered)
        }
        Kind::McpServer => servers::take(ctx.home, folders, &key.name, value),
        Kind::Pin => of_folder(ctx, &folders.here(&key.name), value.as_str()),
        _ => Ok(()),
    }
}

fn of_folder(ctx: &Ctx<'_>, folder: &Path, account: Option<&str>) -> Taken {
    if account.is_some() && !folder.is_dir() {
        return Err(Later::Waits);
    }
    let name = account.map(|name| known(ctx, name)).transpose()?;
    let set = active::set_pin(ctx.home, &folder.to_string_lossy(), name, &support::cwd());
    set.map(|_| ()).map_err(hindered)
}

/// The account that a choice names, once it is on this machine.
fn known<'a>(ctx: &Ctx<'_>, name: &'a str) -> Result<&'a str, Later> {
    let is_always = [AUTO_ACCOUNT, DEFAULT_ACCOUNT].contains(&name);
    let is_here = is_always || support::registry(ctx.home).get(name).is_some();
    is_here.then_some(name).ok_or(Later::Waits)
}

fn account(ctx: &Ctx<'_>, name: &str, record: Option<&Map<String, Value>>) -> Taken {
    let Some(record) = record else {
        return remove(ctx, name);
    };
    let provider = record::provider_of(record).map_err(|why| hindered(why.message))?;
    let held = support::registry(ctx.home).get(name).map(|p| p.provider);
    if held.is_some_and(|held| held != provider) {
        remove(ctx, name)?;
    }
    record::hold(ctx, name, record).map_err(|why| hindered(why.message))
}

/// Remove the account `name` from this machine, unless a session runs on it.
///
/// # Errors
///
/// One does, or its folder was not removed.
pub fn remove(ctx: &Ctx<'_>, name: &str) -> Taken {
    let mut registry = support::registry(ctx.home);
    let Some(held) = registry.get(name).cloned() else {
        return Ok(());
    };
    match change::running_on(ctx.home, name).len() {
        0 => gone(ctx, &mut registry, &held),
        n => Err(Later::Hindered(format!(
            "the fleet removed {name}; it stays here until the {n} running on it end"
        ))),
    }
}

fn gone(ctx: &Ctx<'_>, registry: &mut crate::model::registry::Registry, held: &Profile) -> Taken {
    login_flow::cancel(&held.name);
    let removed = change::remove(ctx.home, ctx.env, registry, held);
    (ctx.emit)(serde_json::json!({ "kind": "profiles", "name": held.name }));
    removed.map(|_| ()).map_err(hindered)
}
