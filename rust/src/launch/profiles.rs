//! What can be launched (Node's profiles.js): two built-ins and the profiles
//! you added.
//!
//! `auto` stands for "the account the router ranks first" and resolves to a
//! real profile at launch. `claude` is the default Claude Code login, launched
//! with nothing changed (cdeck never sets `CLAUDE_CONFIG_DIR` for it and never
//! writes its login). Every other entry is a registered profile: its own config
//! directory and login (Anthropic or Z.ai), or an account that serves models (a key, a
//! subscription, a server of the owner's own), which only cdeck's own harness works on.

use crate::model::paths::{Home, folds_case};
use crate::model::registry::Registry;
use crate::model::store::{self, Read};
use crate::providers::ProviderId;
use serde_json::Value;

use crate::accounts::identity;
use crate::launch::envs::Vars;
use crate::launch::prepare::LoginRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceKind {
    Auto,
    DefaultLogin,
    Login(LoginRecord),
    /// It serves models and holds no login that a program could run on; its numbers are filed
    /// under `key`.
    Served {
        key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub description: String,
    pub kind: ChoiceKind,
    /// The harness its sessions are set to run on.
    pub harness: Option<String>,
}

impl Choice {
    #[must_use]
    pub fn is_zai(&self) -> bool {
        matches!(&self.kind, ChoiceKind::Login(record) if record.provider == ProviderId::Zai)
    }

    /// Whether it holds a login that a program of its own could run on.
    #[must_use]
    pub const fn has_login(&self) -> bool {
        !matches!(self.kind, ChoiceKind::Served { .. })
    }

    #[must_use]
    pub const fn login(&self) -> Option<&LoginRecord> {
        match &self.kind {
            ChoiceKind::Login(record) => Some(record),
            _ => None,
        }
    }
}

/// What the launch picker and the in-session menu call the two built-ins, and what they
/// say under them: one spelling for both.
pub const AUTO_LABEL: &str = "Auto";
pub const AUTO_DESCRIPTION: &str = "the Anthropic profile the router ranks first";
pub const DEFAULT_LOGIN_LABEL: &str = "Claude Code";
pub const DEFAULT_LOGIN_DESCRIPTION: &str = "your default login, unchanged";

/// Every choice, the built-ins first, and the registry's warnings.
#[must_use]
pub fn list_profiles(home: &Home, vars: &Vars) -> (Vec<Choice>, Vec<String>) {
    let cwd = std::env::current_dir().unwrap_or_default();
    let (registry, warnings) = Registry::read(&home.registry(), &cwd);
    let default_account = identity::block_in(&crate::accounts::paths::config_file_path(
        &crate::launch::envs::env_of(vars),
    ))
    .and_then(|b| {
        b.get("emailAddress")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    });
    let mut choices = vec![
        Choice {
            id: "auto".to_owned(),
            description: AUTO_DESCRIPTION.to_owned(),
            kind: ChoiceKind::Auto,
            harness: None,
        },
        Choice {
            id: "claude".to_owned(),
            description: default_account.map_or_else(
                || DEFAULT_LOGIN_DESCRIPTION.to_owned(),
                |a| format!("{a} (your default login)"),
            ),
            kind: ChoiceKind::DefaultLogin,
            harness: None,
        },
    ];
    choices.extend(registry.profiles.iter().map(|profile| {
        let Some(login) = &profile.login else {
            return Choice {
                id: profile.name.clone(),
                description: profile.server.as_ref().map_or_else(
                    || {
                        crate::providers::driver(profile.provider)
                            .label()
                            .to_owned()
                    },
                    |server| {
                        format!(
                            "model server {} · {} (stands in for {})",
                            server.url, server.model.id, server.stand_in
                        )
                    },
                ),
                kind: ChoiceKind::Served {
                    key: crate::accounts::list::usage_key_of(profile),
                },
                harness: profile.harness.clone(),
            };
        };
        let account = login.account.as_ref();
        let description = if profile.provider == ProviderId::Zai {
            "Z.ai GLM Coding Plan".to_owned()
        } else {
            account
                .and_then(|a| a.email.clone())
                .or_else(|| {
                    identity::block_in(&crate::accounts::paths::config_file_in(&login.dir))
                        .and_then(|b| {
                            b.get("emailAddress")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                })
                .unwrap_or_else(|| "Anthropic account, not signed in".to_owned())
        };
        Choice {
            id: profile.name.clone(),
            description,
            kind: ChoiceKind::Login(LoginRecord {
                name: profile.name.clone(),
                provider: profile.provider,
                dir: login.dir.clone(),
                bound: account.cloned(),
            }),
            harness: profile.harness.clone(),
        }
    }));
    (choices, warnings)
}

/// A profile by the name someone typed. Case is folded on filesystems that fold
/// it, because that is how the name was stored when the profile was made.
#[must_use]
pub fn find_profile<'a>(choices: &'a [Choice], id: &str) -> Option<&'a Choice> {
    if id.is_empty() {
        return None;
    }
    choices.iter().find(|c| c.id == id).or_else(|| {
        folds_case()
            .then(|| {
                choices
                    .iter()
                    .find(|c| c.id.to_lowercase() == id.to_lowercase())
            })
            .flatten()
    })
}

/// `cdeck work` means `cdeck --account work`. Only an exact name that
/// exists is taken, so claude's own arguments keep passing straight through;
/// profile names cannot be one of claude's commands. Returns the profile and
/// what is left for claude.
#[must_use]
pub fn take_profile_argument(args: &[String], choices: &[Choice]) -> (Option<String>, Vec<String>) {
    let Some(first) = args.first().filter(|a| !a.starts_with('-')) else {
        return (None, args.to_vec());
    };
    let Some(found) = find_profile(choices, first) else {
        return (None, args.to_vec());
    };
    // `cdeck work -- --help`: the separator has done its job once the name is
    // taken, and claude would treat it as an argument of its own.
    let rest = args.get(1..).unwrap_or_default();
    let rest = if rest.first().is_some_and(|a| a == "--") {
        rest.get(1..).unwrap_or_default()
    } else {
        rest
    };
    (Some(found.id.clone()), rest.to_vec())
}

/// `state.json`'s `lastProfile`, the menu's default.
#[must_use]
pub fn last_profile(home: &Home) -> Option<String> {
    let Read::Json(state) = store::read_json(&home.root().join("state.json")) else {
        return None;
    };
    state
        .get("lastProfile")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Whether `state.json` holds `key` as `true` (`shimsDeclined`, for one).
#[must_use]
pub fn state_flag(home: &Home, key: &str) -> bool {
    let Read::Json(state) = store::read_json(&home.root().join("state.json")) else {
        return false;
    };
    state.get(key) == Some(&Value::Bool(true))
}

/// Merge one key into `state.json`, keeping the others (Node's `writeState`).
pub fn write_state(home: &Home, key: &str, value: Value) -> std::io::Result<()> {
    let path = home.root().join("state.json");
    let mut state = match store::read_json(&path) {
        Read::Json(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    state.insert(key.to_owned(), value);
    store::write_json_atomic(&path, &Value::Object(state), 0o600)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/profiles.json"
    ));

    /// The golden is Node's version 1 registry: the first read converts it and writes it
    /// back, as a launch does, so the listing is read from the version 2 file with no warnings.
    fn home_with_registry() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("profiles.json"), REGISTRY).unwrap();
        let home = Home::at(dir.path());
        let _ = Registry::read(&home.registry(), std::path::Path::new("/"));
        (dir, home)
    }

    #[test]
    fn lists_the_builtins_then_what_the_registry_holds() {
        let (_keep, home) = home_with_registry();
        let (choices, warnings) = list_profiles(&home, &Vars::new());
        let ids: Vec<&str> = choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.get(..2), Some(&["auto", "claude"][..]));
        assert!(ids.len() > 2, "the golden registry holds profiles");
        assert_eq!(warnings, Vec::<String>::new());
        let named = choices.get(2).unwrap();
        assert!(
            named
                .login()
                .is_some_and(|l| l.dir.starts_with('/') || l.dir.chars().nth(1) == Some(':'))
        );
    }

    #[test]
    fn a_profile_name_as_the_first_word_is_taken_and_anything_else_passes() {
        let (_keep, home) = home_with_registry();
        let (choices, _) = list_profiles(&home, &Vars::new());
        let name = choices.get(2).unwrap().id.clone();
        let words = |s: &[&str]| s.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            take_profile_argument(&words(&[&name, "-p", "hi"]), &choices),
            (Some(name.clone()), words(&["-p", "hi"]))
        );
        assert_eq!(
            take_profile_argument(&words(&[&name, "--", "--help"]), &choices),
            (Some(name.clone()), words(&["--help"]))
        );
        assert_eq!(
            take_profile_argument(&words(&["-p", &name]), &choices),
            (None, words(&["-p", &name]))
        );
        assert_eq!(
            take_profile_argument(&words(&["resume"]), &choices),
            (None, words(&["resume"]))
        );
        assert_eq!(take_profile_argument(&[], &choices), (None, vec![]));
    }

    #[test]
    fn state_keeps_the_keys_it_does_not_own() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(dir.path().join("state.json"), r#"{"shimsDeclined":true}"#).unwrap();
        write_state(&home, "lastProfile", Value::from("work")).unwrap();
        assert_eq!(last_profile(&home).as_deref(), Some("work"));
        let text = std::fs::read_to_string(dir.path().join("state.json")).unwrap();
        assert!(text.contains("shimsDeclined"));
    }
}
