//! The Antigravity logins this machine holds: `<cdeck home>/harness/logins.json`, which the
//! sign-in flow fills (one entry per login, each with its own environment root). This module
//! only reads it; the file holds no credential, only where each login's environment lives.

use std::path::PathBuf;

use serde_json::Value;

use crate::harness::agent::HarnessLogin;
use crate::model::paths::Home;

/// The store's path.
#[must_use]
pub fn path(home: &Home) -> PathBuf {
    home.root().join("harness").join("logins.json")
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
}
