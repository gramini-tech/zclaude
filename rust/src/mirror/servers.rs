//! The MCP servers of cdeck's own list, `~/.cdeck/mcp.json`: one that is added on a machine is on
//! every one. A program of the person's lies below their home directory on each machine, and one
//! that cdeck fetched is fetched there too. What Claude Code has for the person in every project
//! comes onto the list once; its file is read and never written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::here::Folders;
use super::take::Later;
use crate::accounts::paths::config_file_path;
use crate::fleet::entries::{Entries, Kind};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{Mark, Read, mark, read_json};
use crate::native::mcp::{kit, own};

/// Stands for the home directory in the store.
const PERSON: &str = "${HOME}/";
/// Names one that cdeck knows and fetches by itself.
const KIT: &str = "kit";

fn servers_in(file: &Value) -> impl Iterator<Item = (&String, &Value)> {
    let servers = file.get(own::SERVERS).and_then(Value::as_object);
    servers.into_iter().flatten()
}

/// `value` with every text in it as `change` makes it.
fn each_text(value: &Value, change: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => change(text).into(),
        Value::Array(all) => all.iter().map(|one| each_text(one, change)).collect(),
        Value::Object(all) => {
            let all = all.iter();
            all.map(|(name, one)| (name.clone(), each_text(one, change)))
                .collect()
        }
        other => other.clone(),
    }
}

/// How the store has the server `name`, of which this machine's list says `entry`.
fn everywhere(home: &Home, folders: &Folders, name: &str, entry: &Value) -> Value {
    if kit::known().contains_key(name) && kit::is_its_own(home.root(), entry) {
        return json!({ KIT: name });
    }
    each_text(entry, &|text| {
        let below = folders.below(text).map(|below| format!("{PERSON}{below}"));
        below.unwrap_or_else(|| text.to_owned())
    })
}

/// The same on this machine.
fn here(folders: &Folders, entry: &Value) -> Value {
    each_text(entry, &|text| {
        let at = text.strip_prefix(PERSON).map(|below| folders.at(below));
        at.map_or_else(|| text.to_owned(), |at| at.to_string_lossy().into_owned())
    })
}

/// The servers of the list as the store has them.
pub(super) fn of_the_list(home: &Home, folders: &Folders, file: &Value) -> BTreeMap<String, Value> {
    let all = servers_in(file);
    all.map(|(name, entry)| (name.clone(), everywhere(home, folders, name, entry)))
        .collect()
}

fn fetched(home: &Home, name: &str) -> Result<(), Later> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = runtime.map_err(|why| Later::Hindered(why.to_string()))?;
    let done = runtime.block_on(kit::add(home.root(), name));
    done.map(|_| ()).map_err(|why| {
        // Some are not made for every machine, and that is no fault of this one.
        tracing::info!(name, %why, "an MCP server of the fleet is not on this machine");
        Later::Waits
    })
}

/// Make the list have `value` for the server `name`; `null`: nothing.
pub(super) fn take(home: &Home, folders: &Folders, name: &str, value: &Value) -> Result<(), Later> {
    let list = own::everywhere(home.root());
    if value.is_null() {
        let gone = kit::remove(home.root(), &list, name);
        return gone.map(|_| ()).map_err(Later::Hindered);
    }
    if value.get(KIT).is_some() {
        return fetched(home, name);
    }
    let entry = here(folders, value);
    own::may_be(name, &entry).map_err(|why| Later::Hindered(format!("{name}: {why}")))?;
    let added = own::add(&list, name, entry);
    added.map(|_| ()).map_err(Later::Hindered)
}

fn of_claude_code(file: &Path) -> Vec<(String, Value)> {
    let Read::Json(all) = read_json(file) else {
        return Vec::new();
    };
    let own = |(name, _): &(&String, &Value)| *name != own::CDECK;
    let all = servers_in(&all).filter(own);
    all.map(|(name, entry)| (name.clone(), entry.clone()))
        .collect()
}

/// Put on the list what Claude Code has and the fleet never heard of. One that was removed stands in
/// the store as removed.
pub(super) fn bring(home: &Home, env: &Env, theirs: &Entries) {
    let list = own::everywhere(home.root());
    for (name, entry) in of_claude_code(&config_file_path(env)) {
        let is_known = theirs.0.contains_key(&Kind::McpServer.of(&*name));
        if !is_known
            && own::may_be(&name, &entry).is_ok()
            && !own::has(&list, &name)
            && let Err(why) = own::add(&list, &name, entry)
        {
            tracing::warn!(name, %why, "a server of Claude Code did not come onto the list");
        }
    }
}

/// Tells whether either list is another than before. Claude Code writes its file every few
/// seconds, and hardly ever a server in it.
pub(super) fn stamp(home: &Home, env: &Env) -> (Mark, [u8; 32]) {
    static LAST: Mutex<BTreeMap<PathBuf, (Mark, [u8; 32])>> = Mutex::new(BTreeMap::new());
    let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let file = config_file_path(env);
    let now = mark(&file);
    let known = last().get(&file).filter(|(then, _)| *then == now).copied();
    let (_, says) = known.unwrap_or_else(|| {
        let all = json!(of_claude_code(&file)).to_string();
        let says = (now, Sha256::digest(all).into());
        last().insert(file, says);
        says
    });
    (mark(&own::everywhere(home.root())), says)
}
