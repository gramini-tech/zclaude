//! Which profile new sessions use and which folders are pinned (Node's
//! active.js, `accounts.json`): read by the launcher, the daemon and the
//! console, written only by the ops area. Neither choice touches a login; both
//! are read when a claude process starts and decide its config directory.

use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::model::env::Env;
use crate::model::paths::{Home, canonical_config_dir};
use crate::model::store::{self, Read};

/// The default login: plain claude, with no config directory set.
pub const DEFAULT_ACCOUNT: &str = "claude";
/// The Anthropic profile the router ranks first when the session starts.
pub const AUTO_ACCOUNT: &str = "auto";

/// `accounts.json`, as Node reads it: the machine-wide choice and the per-folder pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accounts {
    pub active: String,
    /// When `active` was set, as `toISOString` writes it.
    pub since: Option<String>,
    /// Real folder to account, in the file's order.
    pub pins: Vec<(String, String)>,
}

/// What a pin change did: the folder as stored, its account (none when cleared) and every pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinDone {
    pub dir: String,
    pub account: Option<String>,
    pub pins: Vec<(String, String)>,
}

/// A folder as a process started in it sees it: absolute, through any symlink
/// (a pin stored as `/var/x` would never match a claude in `/private/var/x`).
/// A folder that does not exist yet keeps its spelling.
#[must_use]
pub fn real_folder(dir: &str, cwd: &Path) -> String {
    let Ok(canonical) = canonical_config_dir(dir, cwd) else {
        return dir.to_owned();
    };
    // Spelled as a configuration directory is (on Windows that drops the verbatim `\\?\`).
    crate::model::spelling::real(&canonical)
        .ok()
        .and_then(|real| {
            real.to_str()
                .and_then(|real| canonical_config_dir(real, cwd).ok())
        })
        .unwrap_or(canonical)
}

/// The pins as a JSON object, for the API and the file.
#[must_use]
pub fn pins_value(pins: &[(String, String)]) -> Value {
    Value::Object(
        pins.iter()
            .map(|(dir, account)| (dir.clone(), Value::from(account.as_str())))
            .collect(),
    )
}

/// `<home>/accounts.json`.
#[must_use]
pub fn file(home: &Home) -> std::path::PathBuf {
    home.root().join("accounts.json")
}

fn nonblank(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

impl Accounts {
    /// Node's `readAccounts`: anything unreadable is the default, pins are
    /// re-keyed by their real folder (a later duplicate wins, keeping the first's place).
    #[must_use]
    pub fn read(home: &Home, cwd: &Path) -> Self {
        let raw = match store::read_json(&file(home)) {
            Read::Json(Value::Object(raw)) => raw,
            _ => Map::new(),
        };
        let active = raw
            .get("active")
            .and_then(nonblank)
            .unwrap_or(DEFAULT_ACCOUNT)
            .to_owned();
        let mut pins: Vec<(String, String)> = Vec::new();
        for (dir, account) in raw
            .get("pins")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let (Some(account), false) = (nonblank(account), dir.trim().is_empty()) else {
                continue;
            };
            let key = real_folder(dir, cwd);
            match pins.iter_mut().find(|(k, _)| *k == key) {
                Some(existing) => account.clone_into(&mut existing.1),
                None => pins.push((key, account.to_owned())),
            }
        }
        Self {
            active,
            since: raw.get("since").and_then(Value::as_str).map(str::to_owned),
            pins,
        }
    }

    /// The file's content: `active`, `since`, `pins`, in that order.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "active": self.active,
            "since": self.since,
            "pins": pins_value(&self.pins),
        })
    }

    /// Write the file (atomic, 0600) and drop the launch table built from it.
    pub fn save(&self, home: &Home) -> io::Result<()> {
        store::write_json_atomic(&file(home), &self.to_value(), 0o600)?;
        // The active account and the pins are what the shim's table answers from.
        crate::model::launch::invalidate_launch_table(home)
    }

    /// The pin that governs `cwd`: the deepest pinned folder that contains it.
    #[must_use]
    pub fn pin_for(&self, cwd: &Path) -> Option<(&str, &str)> {
        let here = real_folder(&cwd.to_string_lossy(), cwd);
        self.pins
            .iter()
            .filter(|(dir, _)| {
                let prefix = if dir.ends_with('/') {
                    dir.clone()
                } else {
                    format!("{dir}/")
                };
                here == *dir || here.starts_with(&prefix)
            })
            .max_by_key(|(dir, _)| dir.len())
            .map(|(dir, account)| (dir.as_str(), account.as_str()))
    }
}

/// Make `account` the machine's active one (Node's `setActive`).
pub fn set_active(home: &Home, account: &str, now_iso: &str, cwd: &Path) -> io::Result<Accounts> {
    let mut accounts = Accounts::read(home, cwd);
    account.clone_into(&mut accounts.active);
    accounts.since = Some(now_iso.to_owned());
    accounts.save(home)?;
    Ok(accounts)
}

/// Pin a folder to an account, or clear its pin with `None` (Node's `setPin`).
pub fn set_pin(home: &Home, dir: &str, account: Option<&str>, cwd: &Path) -> io::Result<PinDone> {
    let key = real_folder(dir, cwd);
    let mut accounts = Accounts::read(home, cwd);
    match account {
        Some(account) => match accounts.pins.iter_mut().find(|(k, _)| *k == key) {
            Some(existing) => account.clone_into(&mut existing.1),
            None => accounts.pins.push((key.clone(), account.to_owned())),
        },
        None => accounts.pins.retain(|(k, _)| *k != key),
    }
    accounts.save(home)?;
    Ok(PinDone {
        dir: key,
        account: account.map(str::to_owned),
        pins: accounts.pins,
    })
}

/// Why a claude starting in a folder gets the account it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// `CLAUDE_CONFIG_DIR` was already set: a session tree stays on its root's account.
    Inherited,
    Pin {
        account: String,
        dir: String,
    },
    Active {
        account: String,
    },
}

/// The account a claude starting in `cwd` gets (Node's `resolveAccount`).
#[must_use]
pub fn resolve_account(home: &Home, env: &Env, cwd: &Path) -> Resolved {
    if env
        .get("CLAUDE_CONFIG_DIR")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return Resolved::Inherited;
    }
    let accounts = Accounts::read(home, cwd);
    match accounts.pin_for(cwd) {
        Some((dir, account)) => Resolved::Pin {
            account: account.to_owned(),
            dir: dir.to_owned(),
        },
        None => Resolved::Active {
            account: accounts.active,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        (dir, home)
    }

    #[test]
    fn a_missing_or_broken_file_is_the_default_login() {
        let (dir, home) = scratch();
        let accounts = Accounts::read(&home, dir.path());
        assert_eq!(accounts.active, DEFAULT_ACCOUNT);
        assert!(accounts.since.is_none() && accounts.pins.is_empty());
        std::fs::create_dir_all(home.root()).unwrap();
        std::fs::write(file(&home), "{not json").unwrap();
        assert_eq!(Accounts::read(&home, dir.path()).active, DEFAULT_ACCOUNT);
        std::fs::write(file(&home), r#"{"active":"  ","pins":{"":"a","/x":" "}}"#).unwrap();
        let blank = Accounts::read(&home, dir.path());
        assert_eq!(blank.active, DEFAULT_ACCOUNT);
        assert_eq!(blank.pins.len(), 0);
    }

    #[test]
    fn pins_stack_and_the_deepest_folder_governs() {
        let (dir, home) = scratch();
        let work = dir.path().join("work");
        let deep = work.join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        set_pin(&home, &work.to_string_lossy(), Some("one"), dir.path()).unwrap();
        set_pin(&home, &deep.to_string_lossy(), Some("two"), dir.path()).unwrap();
        let accounts = Accounts::read(&home, dir.path());
        let inside = deep.join("src");
        std::fs::create_dir_all(&inside).unwrap();
        assert_eq!(accounts.pin_for(&inside).map(|p| p.1), Some("two"));
        assert_eq!(accounts.pin_for(&work).map(|p| p.1), Some("one"));
        assert_eq!(accounts.pin_for(dir.path()), None);
        let cleared = set_pin(&home, &deep.to_string_lossy(), None, dir.path()).unwrap();
        assert_eq!(cleared.account, None);
        assert_eq!(cleared.pins.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_pin_through_a_symlink_is_kept_under_the_real_folder() {
        let (dir, home) = scratch();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let done = set_pin(&home, &link.to_string_lossy(), Some("work"), dir.path()).unwrap();
        assert_eq!(
            done.dir,
            crate::model::spelling::real(&real)
                .unwrap()
                .to_string_lossy()
        );
    }

    #[test]
    fn an_inherited_config_dir_wins_over_pins_and_the_active_account() {
        let (dir, home) = scratch();
        set_active(&home, "work", "2026-12-20T10:00:00.000Z", dir.path()).unwrap();
        let env = Env::from_pairs([("CLAUDE_CONFIG_DIR", "/somewhere")]);
        assert_eq!(
            resolve_account(&home, &env, dir.path()),
            Resolved::Inherited
        );
        assert_eq!(
            resolve_account(&home, &Env::default(), dir.path()),
            Resolved::Active {
                account: "work".into()
            }
        );
    }
}
