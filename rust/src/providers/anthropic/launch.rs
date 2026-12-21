//! The environment a Claude Code on an Anthropic profile runs with (Node's claude.js
//! `buildProfileEnv` and `buildPlainEnv`): the one home of it. The launcher, `exec`, the shims'
//! table and `account shell` and `account env` all take it from here.

use serde_json::Value;

use crate::model::pairs::Pairs;

type Vars = std::collections::BTreeMap<String, String>;

/// Variables that would quietly repoint or override a profile's login; removed from every child.
pub const HIJACK_KEYS: [&str; 3] = [
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "ANTHROPIC_CONFIG_DIR",
    "ANTHROPIC_PROFILE",
];

fn apply(env: &mut Vars, extra: &Pairs) {
    for (key, value) in extra.iter() {
        env.insert(key.to_owned(), value.to_owned());
    }
}

/// A named profile's environment: the base plus its extra lines, minus the
/// hijack keys, with `CLAUDE_CONFIG_DIR` last so no profile line can move it.
/// `config_dir` is already canonical (the registry and `prepare_launch` make it so).
#[must_use]
pub fn build_profile_env(base: &Vars, config_dir: &str, extra: &Pairs) -> Vars {
    let mut env = base.clone();
    apply(&mut env, extra);
    for key in HIJACK_KEYS {
        env.remove(key);
    }
    env.insert("CLAUDE_CONFIG_DIR".to_owned(), config_dir.to_owned());
    env
}

/// The default login's environment, for a launch that named it. It has no
/// `CLAUDE_CONFIG_DIR`: setting that variable at all moves Claude Code off the default
/// login, even to `~/.claude`, and one inherited from a profile's session (a terminal
/// inside it) would start this one on that profile's account. Everything else is left as
/// the person set it. (A plain `claude` through the shim keeps an inherited directory on purpose: a session
/// tree stays on its root's account. It never comes here.)
#[must_use]
pub fn build_plain_env(base: &Vars, extra: &Pairs) -> Vars {
    let mut env = base.clone();
    apply(&mut env, extra);
    env.remove("CLAUDE_CONFIG_DIR");
    env
}

/// The `Vars` a launch declared as `base`.
#[must_use]
pub fn vars_from(value: Option<&Value>) -> Vars {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect()
}

/// The profile's extra lines, in order.
#[must_use]
pub fn pairs_from(value: Option<&Value>) -> Pairs {
    let mut out = Pairs::default();
    for (key, value) in value.and_then(Value::as_object).into_iter().flatten() {
        if let Some(text) = value.as_str() {
            out.set(key, text);
        }
    }
    out
}

/// `declared`: `base` (the inherited environment), `extra` (the profile's lines) and
/// `configDir` (a profile's directory; absent for the default login).
#[must_use]
pub fn env(declared: &Value) -> Vec<(String, String)> {
    let base = vars_from(declared.get("base"));
    let extra = pairs_from(declared.get("extra"));
    let built = match declared.get("configDir").and_then(Value::as_str) {
        Some(dir) => build_profile_env(&base, dir, &extra),
        None => build_plain_env(&base, &extra),
    };
    built.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_profile_gets_its_config_dir_last_and_loses_the_hijack_keys() {
        let base = vars(&[
            ("PATH", "/bin"),
            ("ANTHROPIC_PROFILE", "x"),
            ("CLAUDE_CONFIG_DIR", "/elsewhere"),
        ]);
        let extra: Pairs = [
            ("FOO", "1"),
            ("CLAUDE_CONFIG_DIR", "/from-extra"),
            ("ANTHROPIC_CONFIG_DIR", "/y"),
        ]
        .into_iter()
        .collect();
        let env = build_profile_env(&base, "/p/home", &extra);
        assert_eq!(
            env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/p/home")
        );
        assert_eq!(env.get("FOO").map(String::as_str), Some("1"));
        assert!(
            !env.contains_key("ANTHROPIC_PROFILE") && !env.contains_key("ANTHROPIC_CONFIG_DIR")
        );
    }

    #[test]
    fn the_default_login_never_gets_a_config_dir() {
        let env = build_plain_env(&vars(&[("A", "1")]), &[("B", "2")].into_iter().collect());
        assert!(!env.contains_key("CLAUDE_CONFIG_DIR"));
        assert_eq!(
            (env.get("A"), env.get("B")),
            (Some(&"1".to_owned()), Some(&"2".to_owned()))
        );
        // Started from a terminal inside a profile's session: its directory is not inherited.
        let inside = vars(&[("CLAUDE_CONFIG_DIR", "/z/profiles/work/home")]);
        let child = build_plain_env(&inside, &Pairs::default());
        assert!(!child.contains_key("CLAUDE_CONFIG_DIR"));
    }

    #[test]
    fn the_declared_launch_picks_a_profile_or_the_default_login() {
        let declared = json!({"base": {"A": "1"}, "extra": {"B": "2"}, "configDir": "/p/home"});
        let env: Vars = env(&declared).into_iter().collect();
        assert_eq!(
            env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/p/home")
        );
        let plain: Vars = env_without_dir();
        assert!(!plain.contains_key("CLAUDE_CONFIG_DIR"));
    }

    fn env_without_dir() -> Vars {
        env(&json!({"base": {"CLAUDE_CONFIG_DIR": "/x"}, "extra": {}}))
            .into_iter()
            .collect()
    }
}
