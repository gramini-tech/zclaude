//! Getting a profile's directory ready to launch: the accounts area's
//! `prepare_launch` (shared items linked, `settings.json` synced, the
//! `--settings` file for what must outrank every settings file), called in
//! process so a launch never waits on the daemon.

use std::io;
use std::path::Path;

use serde_json::{Map, Value};

use crate::accounts::clock::Now;
use crate::model::paths::Home;
use crate::model::registry::{Binding, Registry};

use crate::launch::envs::{Vars, env_of};
use crate::model::pairs::Pairs;

pub use crate::accounts::create::Prepared;
pub use crate::providers::ProviderId;

/// The part of a registry entry a launch needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    pub name: String,
    pub provider: ProviderId,
    pub dir: String,
    /// The account the profile is for, when it has been bound to one.
    pub bound: Option<Binding>,
}

/// Bring a profile's directory up to date and return what claude needs.
pub fn prepare_launch(
    record: &LoginRecord,
    vars: &Vars,
    home: &Home,
    inject: Option<&Pairs>,
) -> io::Result<Prepared> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new("/").to_owned());
    let (registry, _) = Registry::read(&home.registry(), &cwd);
    let profile = registry.get(&record.name).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("the profile \"{}\" is no longer registered", record.name),
        )
    })?;
    let inject: Option<Map<String, Value>> = inject.map(|pairs| {
        pairs
            .iter()
            .map(|(k, v)| (k.to_owned(), Value::String(v.to_owned())))
            .collect()
    });
    crate::accounts::create::prepare_launch(
        home,
        &env_of(vars),
        profile,
        inject.as_ref(),
        Now::real(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(home: &Path) -> Vars {
        [("HOME".to_owned(), home.to_string_lossy().into_owned())]
            .into_iter()
            .collect()
    }

    #[test]
    fn prepares_a_registered_profile_and_reports_a_missing_directory_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let config = home.root().join("profiles/work/home");
        std::fs::create_dir_all(home.root()).unwrap();
        std::fs::write(
            home.registry(),
            serde_json::json!({ "version": 1, "profiles": { "work": {
                "name": "work", "provider": "anthropic",
                "dir": config.to_string_lossy(),
                "share": { "config": true, "history": true }
            }}})
            .to_string(),
        )
        .unwrap();
        let record = LoginRecord {
            name: "work".into(),
            provider: ProviderId::Anthropic,
            dir: config.to_string_lossy().into_owned(),
            bound: None,
        };
        let inject: Pairs = [("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")]
            .into_iter()
            .collect();
        let prepared = prepare_launch(&record, &vars(dir.path()), &home, Some(&inject)).unwrap();
        assert!(prepared.recreated);
        assert_eq!(
            prepared.claude_args.first().map(String::as_str),
            Some("--settings")
        );
        assert!(config.join("settings.json").exists());
        assert!(
            !prepare_launch(&record, &vars(dir.path()), &home, None)
                .unwrap()
                .recreated
        );
    }

    #[test]
    fn an_unregistered_profile_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let record = LoginRecord {
            name: "gone".into(),
            provider: ProviderId::Anthropic,
            dir: dir.path().join("x").to_string_lossy().into_owned(),
            bound: None,
        };
        let error = prepare_launch(&record, &vars(dir.path()), &home, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
