//! The logins of agents beside each agent's own: `<cdeck home>/harness/logins.json`, which
//! `cdeck account agent` writes, one entry a login. The file holds no credential, only where the
//! login's own folder is; what is in there belongs to the agent.

use std::io;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::HarnessLogin;
use crate::model::paths::{Home, PathError};
use crate::model::store;

/// The store's path.
#[must_use]
pub fn path(home: &Home) -> PathBuf {
    home.root().join("harness").join("logins.json")
}

/// The folder that a login `name` of `agent` keeps to itself.
///
/// # Errors
///
/// `name` would leave it.
pub fn root(home: &Home, agent: &str, name: &str) -> Result<PathBuf, PathError> {
    home.profile_root(name)?;
    Ok(home.root().join("harness").join(agent).join(name))
}

/// Write every entry but that of login `name` of `agent`, and then that one, if `at` says where
/// it is.
fn put(home: &Home, agent: &str, name: &str, at: Option<PathBuf>) -> io::Result<()> {
    let path = path(home);
    let held = match store::read_json(&path) {
        store::Read::Missing => json!({}),
        store::Read::Json(value) => value,
        store::Read::Unreadable(why) => return Err(io::Error::other(why)),
    };
    let mut entries: Vec<Value> = held
        .get("logins")
        .unwrap_or(&held)
        .as_array()
        .cloned()
        .unwrap_or_default();
    let is = |entry: &Value, key: &str, value: &str| entry.get(key) == Some(&json!(value));
    entries.retain(|entry| !(is(entry, "agent", agent) && is(entry, "profile", name)));
    if let Some(at) = at {
        entries.push(json!({ "agent": agent, "profile": name, "root": at }));
    }
    store::write_json_atomic(&path, &json!({ "logins": entries }), 0o600)
}

/// Record the login whose folder is `at`.
///
/// # Errors
///
/// The file cannot be read or written.
pub fn keep(home: &Home, agent: &str, name: &str, at: PathBuf) -> io::Result<()> {
    put(home, agent, name, Some(at))
}

/// Take a login out, with its folder where that is one of ours.
///
/// # Errors
///
/// The file cannot be read or written, or the folder stays.
pub fn forget(home: &Home, login: &HarnessLogin) -> io::Result<()> {
    put(home, &login.agent, &login.profile, None)?;
    match root(home, &login.agent, &login.profile) {
        Ok(ours) if ours == login.root && ours.is_dir() => std::fs::remove_dir_all(ours),
        _ => Ok(()),
    }
}

/// The logins that run on `machine` (an entry naming no machine is this one's), in file order.
/// A missing or unreadable file holds none; a malformed entry is skipped.
#[must_use]
pub fn read(home: &Home, machine: &str) -> Vec<HarnessLogin> {
    let Ok(text) = std::fs::read_to_string(path(home)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        tracing::warn!(path = %path(home).display(), "the harness login store is not JSON");
        return Vec::new();
    };
    let list = value.get("logins").unwrap_or(&value);
    list.as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|entry| {
            let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
            let login_machine = text("machine").unwrap_or_else(|| machine.to_owned());
            if login_machine != machine {
                return None;
            }
            Some(HarnessLogin {
                agent: text("agent")?,
                profile: text("profile")?,
                machine: login_machine,
                root: PathBuf::from(text("root").filter(|r| !r.is_empty())?),
                account_label: text("accountLabel"),
                plan: text("plan"),
                windows: Vec::new(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machines_logins_are_read_and_the_rest_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert!(read(&home, "mac").is_empty(), "no file, no login");
        std::fs::create_dir_all(dir.path().join("harness")).unwrap();
        std::fs::write(
            path(&home),
            r#"{"logins":[
              {"agent":"agy","profile":"g1","root":"/r/g1","plan":"ultra"},
              {"agent":"agy","profile":"g2","machine":"lab","root":"/r/g2"},
              {"agent":"agy","profile":"g3","machine":"mac","root":"/r/g3","accountLabel":"x"},
              {"agent":"agy","root":"/r/none"}, {"agent":"agy","profile":"g4","root":""}]}"#,
        )
        .unwrap();
        let logins = read(&home, "mac");
        let names: Vec<_> = logins.iter().map(|l| l.profile.as_str()).collect();
        assert_eq!(names, ["g1", "g3"]);
        assert_eq!(logins[0].plan.as_deref(), Some("ultra"));
        assert_eq!(logins[1].account_label.as_deref(), Some("x"));
    }

    #[test]
    fn a_login_is_kept_once_and_goes_with_its_own_folder_only() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let theirs = dir.path().join("theirs");
        std::fs::create_dir_all(&theirs).unwrap();
        let ours = root(&home, "agy", "two").unwrap();
        std::fs::create_dir_all(&ours).unwrap();
        let beside = root(&home, "agy", "one").unwrap();
        std::fs::create_dir_all(&beside).unwrap();
        keep(&home, "agy", "one", theirs.clone()).unwrap();
        keep(&home, "agy", "two", ours.clone()).unwrap();
        keep(&home, "agy", "two", ours.clone()).unwrap();
        let names = |home: &Home| -> Vec<String> {
            let all = read(home, "mac").into_iter();
            all.map(|login| login.profile).collect()
        };
        assert_eq!(names(&home), ["one", "two"]);
        for login in read(&home, "mac") {
            forget(&home, &login).unwrap();
        }
        assert_eq!(names(&home), [""; 0]);
        assert!(theirs.is_dir() && beside.is_dir() && !ours.exists());
        assert!(root(&home, "agy", "../x").is_err());
        // A file that cannot be read is not written over.
        std::fs::write(path(&home), "{").unwrap();
        assert!(keep(&home, "agy", "one", theirs).is_err());
    }
}
