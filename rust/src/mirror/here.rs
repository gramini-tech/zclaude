//! What this machine has of what the fleet has in common, as entries of the store: its accounts,
//! its routes, the account that new sessions start on, those of single folders, and MCP servers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::servers;
use crate::accounts::{record, support};
use crate::fleet::entries::{Entries, Key, Kind};
use crate::model::active::{self, Accounts, DEFAULT_ACCOUNT, real_folder};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::store::{Read, read_json};
use crate::native::mcp::own;

/// A person's folders have the same names below their home directory on every machine.
pub struct Folders {
    home: String,
    /// As the person's variables spell it, which may lead there through a link.
    spelled: String,
}

impl Folders {
    #[must_use]
    pub fn of(env: &Env) -> Self {
        let home = env.get("HOME").unwrap_or_default();
        Self {
            home: real_folder(home, &support::cwd()),
            spelled: home.to_owned(),
        }
    }

    /// Where `path` lies below the home directory, with `/` on every system.
    pub(super) fn below(&self, path: &str) -> Option<String> {
        let homes = [&self.home, &self.spelled].into_iter();
        let mut homes = homes.filter(|home| !home.is_empty());
        let below = homes.find_map(|home| Path::new(path).strip_prefix(home).ok())?;
        let parts: Vec<_> = below.iter().map(|part| part.to_string_lossy()).collect();
        (!parts.is_empty()).then(|| parts.join("/"))
    }

    /// `~/work`, whichever way this system writes it.
    fn everywhere(&self, dir: &str) -> String {
        let below = self.below(dir).map(|below| format!("~/{below}"));
        below.unwrap_or_else(|| dir.to_owned())
    }

    /// What lies at `below` in the home directory here.
    pub(super) fn at(&self, below: &str) -> PathBuf {
        below
            .split('/')
            .fold(PathBuf::from(&self.home), |at, part| at.join(part))
    }

    /// The folder here that is `~/work` everywhere.
    #[must_use]
    pub fn here(&self, folder: &str) -> PathBuf {
        let below = folder.strip_prefix("~/");
        below.map_or_else(|| PathBuf::from(folder), |below| self.at(below))
    }

    /// What names it in the list of folders with an account of their own.
    #[must_use]
    pub fn listed(&self, folder: &str) -> String {
        real_folder(&self.here(folder).to_string_lossy(), &support::cwd())
    }
}

#[derive(Debug, Default)]
pub struct Here {
    pub values: BTreeMap<Key, Value>,
    /// Kinds whose file is not there: nobody deleted what they had, this machine lost it.
    lost: Vec<Kind>,
    /// Records that this cdeck does not read.
    unread: BTreeSet<Key>,
}

impl Here {
    /// # Errors
    ///
    /// One of the files is there and is not read: what is in it is not known.
    pub fn read(home: &Home, folders: &Folders, theirs: &Entries) -> Result<Self, String> {
        let mut here = Self::default();
        let accounts = here.file(&home.registry(), &[Kind::Profile])?;
        let routes = here.file(&home.route_table(), &[Kind::Router])?;
        here.file(&active::file(home), &[Kind::Active, Kind::Pin])?;
        here.accounts(&support::registry(home), &accounts.unwrap_or_default());
        let servers = here.file(&own::everywhere(home.root()), &[Kind::McpServer])?;
        let servers = servers.map(|file| servers::of_the_list(home, folders, &file));
        let servers = servers.into_iter().flatten();
        here.values
            .extend(servers.map(|(name, entry)| (Kind::McpServer.of(name), entry)));
        let routes = routes.map(|routes| (Kind::Router.alone(), routes));
        here.values.extend(routes);
        // Of a file that is not there it reads the usual account and no folder.
        here.choices(&Accounts::read(home, &support::cwd()), folders, theirs);
        Ok(here)
    }

    fn file(&mut self, path: &Path, kinds: &[Kind]) -> Result<Option<Value>, String> {
        match read_json(path) {
            Read::Json(value) => Ok(Some(value)),
            Read::Missing => {
                self.lost.extend(kinds);
                Ok(None)
            }
            Read::Unreadable(why) => Err(format!("{} is not read: {why}", path.display())),
        }
    }

    fn accounts(&mut self, registry: &Registry, file: &Value) {
        let all = registry.profiles.iter();
        let all = all.map(|one| (Kind::Profile.of(&*one.name), record::portable(one)));
        self.values.extend(all);
        let written = file.get("profiles").and_then(Value::as_object);
        let written = written.into_iter().flat_map(|all| all.keys());
        let written = written.map(|name| Kind::Profile.of(name.as_str()));
        let unread = written.filter(|key| !self.values.contains_key(key));
        self.unread = unread.collect();
    }

    fn choices(&mut self, chosen: &Accounts, folders: &Folders, theirs: &Entries) {
        if chosen.active != DEFAULT_ACCOUNT {
            let active = Value::from(chosen.active.as_str());
            self.values.insert(Kind::Active.alone(), active);
        }
        // A folder that the store names by a link to it keeps that name.
        let known = theirs.0.keys().filter(|key| key.kind == Kind::Pin);
        let known: BTreeMap<String, &Key> =
            known.map(|key| (folders.listed(&key.name), key)).collect();
        for (dir, account) in &chosen.pins {
            let new = || Kind::Pin.of(folders.everywhere(dir));
            let key = known.get(dir).map_or_else(new, |key| (*key).clone());
            self.values.insert(key, Value::from(account.as_str()));
        }
    }

    /// What is at `key`; `null` for nothing.
    #[must_use]
    pub fn at(&self, key: &Key) -> &Value {
        self.values.get(key).unwrap_or(&Value::Null)
    }

    /// Whether what this machine has at `key`, or that it has nothing, can be told.
    #[must_use]
    pub fn knows(&self, key: &Key) -> bool {
        !self.unread.contains(key)
    }

    /// Whether this machine lost what it had at `key`.
    #[must_use]
    pub fn lost(&self, key: &Key) -> bool {
        self.lost.contains(&key.kind)
    }
}
