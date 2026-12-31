//! cdeck's own list of MCP servers, `mcp.json` in its folder, in the form that every harness
//! reads: `mcpServers`. Beside them stands which servers are off in which project. Files of other
//! programs are read and never written.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::Server;
use crate::model::store::{self, Read};

pub const SERVERS: &str = "mcpServers";
/// The name that cdeck itself has as a server of Claude Code.
pub const CDECK: &str = "cdeck";
const OFF: &str = "off";

/// The list for everything, in cdeck's folder `home`.
#[must_use]
pub fn everywhere(home: &Path) -> PathBuf {
    home.join("mcp.json")
}

/// The list that a project brings along.
#[must_use]
pub fn of_project(root: &Path) -> PathBuf {
    root.join(".mcp.json")
}

fn read(file: &Path) -> Result<Map<String, Value>, String> {
    match store::read_json(file) {
        Read::Missing => Ok(Map::new()),
        Read::Json(Value::Object(all)) => Ok(all),
        Read::Json(_) => Err(format!("{} is no list of servers", file.display())),
        Read::Unreadable(why) => Err(format!("{} is not read ({why})", file.display())),
    }
}

fn write(file: &Path, all: Map<String, Value>) -> Result<(), String> {
    // A header may hold a key; a project's list is for everybody who has the project.
    let mode = if file.ends_with(".mcp.json") {
        0o644
    } else {
        0o600
    };
    store::write_json_atomic(file, &Value::Object(all), mode).map_err(|e| e.to_string())
}

/// What `file` has under `name`, made if it is not there.
fn part<'a>(
    all: &'a mut Map<String, Value>,
    name: &str,
) -> Result<&'a mut Map<String, Value>, String> {
    let part = all.entry(name).or_insert_with(|| json!({}));
    let is_known = format!("`{name}` is no table");
    part.as_object_mut().ok_or(is_known)
}

/// Whether an entry can stand on a list under this name.
///
/// # Errors
///
/// What is wrong with it, for the person who wrote it.
pub fn may_be(name: &str, entry: &Value) -> Result<(), String> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    if !name.chars().all(is_name) {
        return Err("A server's name has letters, digits, - and _ only.".to_owned());
    }
    let known = Server::of(name, entry, &|_| None);
    known
        .map(|_| ())
        .ok_or_else(|| "An address begins with https:// or http://.".to_owned())
}

/// Put a server on the list; whether there was one of this name.
///
/// # Errors
///
/// The list is not read or not written.
pub fn add(file: &Path, name: &str, entry: Value) -> Result<bool, String> {
    let mut all = read(file)?;
    let had = part(&mut all, SERVERS)?.insert(name.to_owned(), entry);
    write(file, all)?;
    Ok(had.is_some())
}

/// Take a server off the list; whether there was one.
///
/// # Errors
///
/// The list is not read or not written.
pub fn remove(file: &Path, name: &str) -> Result<bool, String> {
    let mut all = read(file)?;
    if part(&mut all, SERVERS)?.shift_remove(name).is_none() {
        return Ok(false);
    }
    write(file, all)?;
    Ok(true)
}

/// The programs that the servers of a list run.
///
/// # Errors
///
/// The list is not read.
pub fn runs(file: &Path) -> Result<Vec<PathBuf>, String> {
    let all = read(file)?;
    let servers = all.get(SERVERS).and_then(Value::as_object);
    let all = servers.into_iter().flat_map(Map::values);
    Ok(all.flat_map(run_by).collect())
}

/// The program of one entry, and the files that it is given.
pub fn run_by(entry: &Value) -> impl Iterator<Item = PathBuf> {
    let args = entry.get("args").and_then(Value::as_array);
    let all = entry.get("command").into_iter();
    let all = all.chain(args.into_iter().flatten());
    all.filter_map(|one| one.as_str().map(PathBuf::from))
}

/// Whether `file` has a server of this name.
#[must_use]
pub fn has(file: &Path, name: &str) -> bool {
    let all = read(file).unwrap_or_default();
    all.get(SERVERS).is_some_and(|all| all.get(name).is_some())
}

/// Switch a server on or off for the project at `root`.
///
/// # Errors
///
/// The list is not read or not written.
pub fn switch(home: &Path, root: &Path, name: &str, is_on: bool) -> Result<(), String> {
    let file = everywhere(home);
    let mut all = read(&file)?;
    let mut names = off(&Value::Object(all.clone()), root);
    names.retain(|other| other != name);
    if !is_on {
        names.push(name.to_owned());
    }
    let projects = part(&mut all, OFF)?;
    let root = root.to_string_lossy().into_owned();
    if names.is_empty() {
        projects.shift_remove(&root);
    } else {
        projects.insert(root, names.into());
    }
    write(&file, all)
}

/// The servers that are off in the project at `root`, by the list `all`.
#[must_use]
pub fn off(all: &Value, root: &Path) -> Vec<String> {
    let names = all
        .get(OFF)
        .and_then(|off| off.get(&*root.to_string_lossy()));
    let names = names.and_then(Value::as_array).into_iter().flatten();
    names
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_put_on_the_list_switched_and_taken_off_and_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path(), Path::new("/work/x"));
        let file = everywhere(home);
        std::fs::write(&file, r#"{"mcpServers":{"a":{"command":"a"}},"note":1}"#).unwrap();
        assert!(!add(&file, "b", json!({ "url": "https://b.example" })).unwrap());
        assert!(add(&file, "b", json!({ "url": "https://c.example" })).unwrap());
        let now = || Value::Object(read(&file).unwrap());
        switch(home, root, "a", false).unwrap();
        switch(home, root, "a", false).unwrap();
        assert_eq!(off(&now(), root), ["a"]);
        assert_eq!(off(&now(), Path::new("/work/y")), [""; 0]);
        switch(home, root, "a", true).unwrap();
        assert_eq!(off(&now(), root), [""; 0]);
        assert!(remove(&file, "a").unwrap());
        assert!(!remove(&file, "a").unwrap());
        assert_eq!(
            now(),
            json!({ "mcpServers": { "b": { "url": "https://c.example" } }, "note": 1, "off": {} })
        );
    }
}
