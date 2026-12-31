//! The process environment as the launch code reads it. What a provider's Claude Code runs
//! with is the provider's own (`Driver::launch_env`).

use std::collections::BTreeMap;

use crate::fleet::variables;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::service::models::newest_claude;

/// A process environment as a plain map.
pub type Vars = BTreeMap<String, String>;

/// Variables that override a subscription login. Reported, never dropped:
/// someone may have set them on purpose. `CLAUDE_CODE_OAUTH_TOKEN` is listed
/// because Claude Code deletes the default Keychain entry when it is set.
pub const OVERRIDING_AUTH_KEYS: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// The running process's environment as a map (variables that are not UTF-8 are left out).
/// Only a command's or a session's entry point reads it; everything below takes the `Env`
/// or `Vars` it is handed.
///
/// # Panics
///
/// In test builds, always: a test that reached it would act on the real HOME.
#[must_use]
#[allow(clippy::panic)] // test builds only
pub fn process_vars() -> Vars {
    #[cfg(test)]
    panic!("a test reached the process environment: hand it an Env with a scratch HOME");
    #[cfg(not(test))]
    vars_of(&Env::process())
}

/// An environment as the map the launch code reads.
#[must_use]
pub fn vars_of(env: &Env) -> Vars {
    env.vars()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// `vars` as the `Env` the rest of cdeck reads.
#[must_use]
pub fn env_of(vars: &Vars) -> Env {
    Env::from_pairs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// Claude Code takes `opus` for the newest one that its own version knows, which an older program
/// has wrong. The catalogue knows better. A model that the person has named stays, so this comes
/// after the check for conflicts with their settings.
#[must_use]
pub fn with_the_newest_models(mut child: Vars, home: &Home) -> Vars {
    for (family, id) in newest_claude(home) {
        let key = format!("ANTHROPIC_DEFAULT_{}_MODEL", family.to_ascii_uppercase());
        child.entry(key).or_insert(id);
    }
    child
}

/// The variables of a window with the keys of the fleet.
#[must_use]
pub fn with_the_keys(mut child: Vars, home: &Home) -> Vars {
    let add = variables::lacking(home, &|name| child.get(name).cloned());
    child.extend(add);
    child
}

/// Which overriding variables are set (non-blank) in an environment.
#[must_use]
pub fn overriding_auth_vars(env: &Env) -> Vec<&'static str> {
    OVERRIDING_AUTH_KEYS
        .into_iter()
        .filter(|key| env.pick(key).is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn blank_keys_are_not_overrides() {
        let found = overriding_auth_vars(&env_of(&vars(&[
            ("ANTHROPIC_API_KEY", "  "),
            ("ANTHROPIC_AUTH_TOKEN", "t"),
        ])));
        assert_eq!(found, ["ANTHROPIC_AUTH_TOKEN"]);
    }
}
