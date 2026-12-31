//! The folder of Claude Code on this machine: where a shared file is, and writing it there.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::list::Written;
use super::travel::{HomeDir, with_logins_of, without_logins};
use super::which::{SETTINGS, TREES, is_shared, setting};
use crate::accounts::{fsx, paths};
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::store::write_atomic;

pub struct Place {
    pub root: PathBuf,
    pub home: HomeDir,
    /// Held by whoever writes settings.
    lock: PathBuf,
}

fn is_a_name(part: &str) -> bool {
    let is_odd = cfg!(windows) && part.contains(['\\', ':']);
    !part.is_empty() && part != ".." && !is_odd
}

fn missing_is_none<T>(done: io::Result<T>) -> io::Result<Option<T>> {
    match done {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        done => done.map(Some),
    }
}

impl Place {
    #[must_use]
    pub fn of(home: &Home, env: &Env) -> Self {
        Self {
            root: paths::default_config_dir(home, env).into(),
            home: HomeDir::new(env.get("HOME").unwrap_or_default()),
            lock: home.credentials_lock(),
        }
    }

    /// Where the shared file `name` is; `None` for what is none, or leads out of the folder.
    #[must_use]
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        if setting(name).is_some() {
            return Some(self.root.join(SETTINGS));
        }
        let below = is_shared(name).then(|| self.home.name_here(name))?;
        let is_within = below.split('/').all(is_a_name);
        is_within.then(|| self.root.join(below))
    }

    /// The settings; `None`: there is no such file.
    ///
    /// # Errors
    ///
    /// It is not read, or somebody is in the middle of writing it.
    pub fn settings(&self) -> io::Result<Option<Map<String, Value>>> {
        let Some(bytes) = missing_is_none(fs::read(self.root.join(SETTINGS)))? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes).map(Some).map_err(|why| {
            let why = format!("{SETTINGS} is not JSON, so its settings stay as they are: {why}");
            io::Error::new(io::ErrorKind::InvalidData, why)
        })
    }

    /// The `value` of the setting `key` as every machine reads it.
    #[must_use]
    pub fn setting_everywhere(&self, key: &str, value: &Value) -> Vec<u8> {
        let value = self.home.setting_everywhere(&without_logins(key, value));
        value.to_string().into_bytes()
    }

    /// What is in the shared file `name`, as every machine reads it; `None`: it is not there.
    ///
    /// # Errors
    ///
    /// It is there and not read.
    pub fn content(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        if let Some(key) = setting(name) {
            let all = self.settings()?;
            let value = all.as_ref().and_then(|all| all.get(key));
            return Ok(value.map(|value| self.setting_everywhere(key, value)));
        }
        let file = self.file(name).map(|file| self.read(&file));
        file.map_or(Ok(None), missing_is_none)
    }

    /// What is in a file or a link, as every machine reads it.
    fn read(&self, file: &Path) -> io::Result<Vec<u8>> {
        if !fsx::is_link(file) {
            return Ok(self.home.bytes_everywhere(fs::read(file)?));
        }
        let target = fs::read_link(file)?;
        let target = self.home.link_everywhere(&target.to_string_lossy());
        Ok(target.into_bytes())
    }

    /// Make the shared file `name` what was `written`, with `content` in it.
    ///
    /// # Errors
    ///
    /// It is not there; what was before still is.
    pub fn put(&self, name: &str, written: &Written, content: &[u8]) -> io::Result<()> {
        if let Some(key) = setting(name) {
            let value: Value = serde_json::from_slice(content)?;
            return self.set(key, Some(&self.home.setting_here(&value)));
        }
        let file = self.file(name);
        let file = file.ok_or_else(|| io::Error::other("this is no shared file"))?;
        if written.is_link {
            let target = self.home.path_here(&String::from_utf8_lossy(content));
            return fsx::link_over(Path::new(&target), &file);
        }
        write_atomic(&file, &self.home.bytes_here(content), written.mode)
    }

    /// Take the shared file `name` away, and the folders that are empty without it.
    ///
    /// # Errors
    ///
    /// It is still there.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        if let Some(key) = setting(name) {
            return self.set(key, None);
        }
        let Some(file) = self.file(name) else {
            return Ok(());
        };
        missing_is_none(fsx::unlink(&file))?;
        let is_kept =
            |dir: &Path| dir == self.root || TREES.iter().any(|t| dir == self.root.join(t));
        let empty = file.ancestors().skip(1).take_while(|dir| !is_kept(dir));
        for dir in empty {
            // Not empty: it stays, and those above it.
            if fs::remove_dir(dir).is_err() {
                break;
            }
        }
        Ok(())
    }

    /// The setting `key` as `value` has it, `None` for none. This machine's logins in it stay.
    fn set(&self, key: &str, value: Option<&Value>) -> io::Result<()> {
        let _alone = Lock::acquire(&self.lock, Policy::CREDENTIALS).map_err(io::Error::other)?;
        let before = self.settings()?;
        let mut all = before.clone().unwrap_or_default();
        let nothing = Value::Object(Map::new());
        let whole = with_logins_of(key, value.unwrap_or(&nothing), all.get(key));
        if value.is_some() || whole != nothing {
            all.insert(key.to_owned(), whole);
        } else {
            all.shift_remove(key);
        }
        if before.as_ref() == Some(&all) {
            return Ok(());
        }
        let text = fsx::serialise(&Value::Object(all));
        fsx::write_atomic(&self.root.join(SETTINGS), &text, 0o644)
    }
}
