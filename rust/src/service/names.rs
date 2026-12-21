//! What ties a service to one zclaude home, and where its files live (Node's
//! os-service.js). launchd labels and systemd units belong to the user, not to
//! `HOME`: a run under a scratch home that used the bare names would boot out or
//! replace the live router (19 Dec 2026: an installer test did exactly that).
//! The scope, eight hex characters of the home's path for any home but the
//! account's own `~/.zclaude`, makes such a run reach only its own services.

use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::{self, Home};
use sha2::{Digest, Sha256};

/// The paths a service's names and files derive from.
#[derive(Debug, Clone)]
pub struct Place {
    zclaude_home: PathBuf,
    /// The account's own home from the user database; `HOME` can be anything a caller set.
    account_home: PathBuf,
    /// `HOME`, else the account's home: where `Library/LaunchAgents` is.
    home: PathBuf,
    xdg_config: Option<PathBuf>,
}

impl Place {
    #[must_use]
    pub fn new(
        zclaude_home: impl Into<PathBuf>,
        account_home: impl Into<PathBuf>,
        home: impl Into<PathBuf>,
        xdg_config: Option<PathBuf>,
    ) -> Self {
        Self {
            zclaude_home: zclaude_home.into(),
            account_home: account_home.into(),
            home: home.into(),
            xdg_config,
        }
    }

    #[must_use]
    pub fn from_env(home: &Home, env: &Env) -> Self {
        let account = account_home();
        let user_home = env
            .pick("HOME")
            .map_or_else(|| account.clone(), PathBuf::from);
        Self::new(
            home.root(),
            account,
            user_home,
            env.pick("XDG_CONFIG_HOME").map(PathBuf::from),
        )
    }

    /// `""` for the account's own `~/.zclaude`, else eight hex characters of this home's path.
    #[must_use]
    pub fn scope(&self) -> String {
        let here = resolve(&self.zclaude_home);
        if here == resolve(&self.account_home.join(".zclaude")) {
            return String::new();
        }
        let digest = Sha256::digest(here.as_bytes());
        paths::hex(digest.get(..4).unwrap_or_default())
    }

    /// `com.zclaude.router`, or `com.zclaude.router.<scope>`.
    #[must_use]
    pub fn label(&self, base: &str) -> String {
        match self.scope().as_str() {
            "" => base.to_owned(),
            scope => format!("{base}.{scope}"),
        }
    }

    /// `zclaude-router.service`, or `zclaude-router-<scope>.service`.
    #[must_use]
    pub fn unit(&self, unit: &str) -> String {
        let scope = self.scope();
        match (scope.as_str(), unit.rsplit_once('.')) {
            ("", _) | (_, None) => unit.to_owned(),
            (scope, Some((stem, ext))) => format!("{stem}-{scope}.{ext}"),
        }
    }

    /// `zclaude-router`, or `zclaude-router-<scope>`: the Task Scheduler task's name, the unit
    /// without its extension (Windows).
    #[must_use]
    pub fn task(&self, unit: &str) -> String {
        self.unit(unit)
            .rsplit_once('.')
            .map_or_else(|| self.unit(unit), |(stem, _)| stem.to_owned())
    }

    /// `<home>/services/<task>.xml`: the task definition Windows is registered from, kept beside
    /// the units and agents other systems keep, so `current` and a rewrite work the same way.
    #[must_use]
    pub fn task_path(&self, unit: &str) -> PathBuf {
        self.zclaude_home
            .join("services")
            .join(format!("{}.xml", self.task(unit)))
    }

    /// The zclaude home these names belong to.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.zclaude_home
    }

    #[must_use]
    pub fn agent_path(&self, label_base: &str) -> PathBuf {
        self.home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{}.plist", self.label(label_base)))
    }

    /// `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user`.
    #[must_use]
    pub fn units_dir(&self) -> PathBuf {
        self.xdg_config
            .clone()
            .unwrap_or_else(|| self.home.join(".config"))
            .join("systemd")
            .join("user")
    }

    #[must_use]
    pub fn unit_path(&self, unit_base: &str) -> PathBuf {
        self.units_dir().join(self.unit(unit_base))
    }

    /// What a service of a home that is not the account's own `~/.zclaude` must run with: the
    /// launchd job, systemd unit or task gets none of this process's environment, so without it
    /// a service installed from a scratch home would run on the live one. Empty for the account's
    /// own home, whose services need nothing.
    #[must_use]
    pub fn pinned_env(&self) -> Vec<(String, String)> {
        if self.scope().is_empty() {
            return Vec::new();
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut pinned = vec![("ZCLAUDE_HOME".to_owned(), text(&self.zclaude_home))];
        if resolve(&self.home) != resolve(&self.account_home) {
            pinned.push(("HOME".to_owned(), text(&self.home)));
            if cfg!(windows) {
                pinned.push(("USERPROFILE".to_owned(), text(&self.home)));
            }
        }
        if let Some(xdg) = &self.xdg_config {
            pinned.push(("XDG_CONFIG_HOME".to_owned(), text(xdg)));
        }
        pinned
    }

    /// The crontab marker: a line is ours only when it ends with it.
    #[must_use]
    pub fn cron_marker(&self) -> String {
        match self.scope().as_str() {
            "" => "# zclaude renew".to_owned(),
            scope => format!("# zclaude renew {scope}"),
        }
    }
}

/// Node's `path.resolve` for the paths here: absolute, normalised, no trailing separator.
fn resolve(path: &Path) -> String {
    let text = path.to_string_lossy();
    // Windows: a path that starts with a separator and names no drive is kept as written (a
    // test fixture's, or the current drive's root); joined onto the cwd it would scope a home
    // by where the command ran from.
    #[cfg(windows)]
    if text.starts_with(['/', '\\']) && !path.is_absolute() {
        return paths::canonical_config_dir(&text.replace('\\', "/"), &Path::new("/"))
            .unwrap_or_else(|_| text.into_owned());
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    paths::canonical_config_dir(&text, &cwd).unwrap_or_else(|_| text.into_owned())
}

#[cfg(unix)]
fn account_home() -> PathBuf {
    nix::unistd::User::from_uid(nix::unistd::Uid::current())
        .ok()
        .flatten()
        .map(|user| user.dir)
        .or_else(crate::model::paths::real_home)
        .unwrap_or_default()
}

#[cfg(not(unix))]
fn account_home() -> PathBuf {
    crate::model::paths::real_home().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden() -> serde_json::Value {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/names.json"
        )))
        .unwrap()
    }

    fn scratch() -> Place {
        Place::new(
            "/tmp/zc-golden/home",
            "/Users/node-account",
            "/Users/u",
            Some(PathBuf::from("/Users/u/.config")),
        )
    }

    fn text(value: &serde_json::Value, key: &str) -> String {
        value.get(key).and_then(|v| v.as_str()).unwrap().to_owned()
    }

    #[test]
    fn a_scratch_home_gets_the_scope_node_computes() {
        let names = golden();
        let place = scratch();
        assert_eq!(place.scope(), text(&names, "scratchScope"));
        assert_eq!(
            place.label("com.zclaude.router"),
            text(&names, "routerLabelScratch")
        );
        assert_eq!(
            place.label("com.zclaude.sync"),
            text(&names, "syncLabelScratch")
        );
        assert_eq!(
            place.unit("zclaude-keys.service"),
            text(&names, "keysUnitScratch")
        );
        assert_eq!(
            place.unit("zclaude-renew.timer"),
            text(&names, "renewTimerScratch")
        );
        assert_eq!(
            Place::new("/tmp/other", "/Users/node-account", "/Users/u", None).scope(),
            text(&names, "otherScope")
        );
    }

    #[test]
    fn the_accounts_own_home_has_no_scope_so_it_keeps_the_bare_names() {
        let own = Place::new("/Users/u/.zclaude/", "/Users/u", "/Users/u", None);
        assert_eq!(own.scope(), "");
        assert_eq!(own.label("com.zclaude.router"), "com.zclaude.router");
        assert_eq!(own.unit("zclaude-router.service"), "zclaude-router.service");
        assert_eq!(own.cron_marker(), "# zclaude renew");
        // HOME pointing elsewhere does not make a home the account's own.
        let faked = Place::new("/tmp/zc/.zclaude", "/Users/u", "/tmp/zc", None);
        assert_ne!(faked.scope(), "");
    }

    #[test]
    fn file_locations_follow_node() {
        let names = golden();
        let place = scratch();
        // The goldens say the paths as POSIX; Windows joins with backslashes.
        let posix = |p: PathBuf| p.to_string_lossy().replace('\\', "/");
        assert_eq!(
            posix(place.agent_path("com.zclaude.sync")),
            text(&names, "syncAgentPath")
        );
        assert_eq!(
            posix(place.agent_path("com.zclaude.renew")),
            text(&names, "renewAgentPath")
        );
        assert_eq!(
            posix(place.unit_path("zclaude-sync.service")),
            text(&names, "syncUnitPath")
        );
        let paths = names.get("renewTimerPaths").unwrap();
        assert_eq!(
            posix(place.unit_path("zclaude-renew.timer")),
            text(paths, "timer")
        );
        assert_eq!(posix(place.units_dir()), text(paths, "dir"));
        let plain = Place::new("/z", "/a", "/Users/u", None);
        assert_eq!(
            plain.units_dir(),
            PathBuf::from("/Users/u/.config/systemd/user")
        );
    }
}
