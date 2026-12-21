//! The environment a profile's Claude Code runs with (Node's claude.js
//! `buildProfileEnv`, `buildPlainEnv`, `buildZaiEnv`). The one home of that
//! environment: the launcher, `exec`, the shims' table and `account shell`
//! and `account env` all take it from here.

use std::collections::BTreeMap;

use crate::model::env::Env;

use crate::launch::layered::Models;
use crate::model::pairs::Pairs;

/// A process environment as a plain map.
pub type Vars = BTreeMap<String, String>;

/// Variables that would quietly repoint or override a profile's login; removed from every child.
pub const HIJACK_KEYS: [&str; 3] = [
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "ANTHROPIC_CONFIG_DIR",
    "ANTHROPIC_PROFILE",
];

/// Variables that override a subscription login. Reported, never dropped:
/// someone may have set them on purpose. `CLAUDE_CODE_OAUTH_TOKEN` is listed
/// because Claude Code deletes the default Keychain entry when it is set.
pub const OVERRIDING_AUTH_KEYS: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// A window this large or larger is Claude Code's 1M path (`[1m]` on the id).
const ONE_MILLION: u64 = 1_000_000;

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

/// `vars` as the `Env` the rest of zclaude reads.
#[must_use]
pub fn env_of(vars: &Vars) -> Env {
    Env::from_pairs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

/// Which overriding variables are set (non-blank) in an environment.
#[must_use]
pub fn overriding_auth_vars(env: &Env) -> Vec<&'static str> {
    OVERRIDING_AUTH_KEYS
        .into_iter()
        .filter(|key| env.pick(key).is_some())
        .collect()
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

fn apply(env: &mut Vars, extra: &Pairs) {
    for (key, value) in extra.iter() {
        env.insert(key.to_owned(), value.to_owned());
    }
}

/// Everything a Z.ai session adds to the base environment.
pub struct ZaiSession<'a> {
    pub api_key: &'a str,
    pub anthropic_base: &'a str,
    pub models: &'a Models,
    pub config_dir: Option<&'a str>,
    /// Context windows by model (`service::models::known_context_windows`: Z.ai's published
    /// table, or what was set in the console).
    pub windows: &'a std::collections::BTreeMap<String, u64>,
}

/// A Z.ai profile's environment: the extra lines first, the Z.ai essentials after so they win.
#[must_use]
pub fn build_zai_env(base: &Vars, extra: &Pairs, session: &ZaiSession<'_>) -> Vars {
    let mut env = base.clone();
    env.remove("ANTHROPIC_API_KEY");
    for key in HIJACK_KEYS {
        env.remove(key);
    }
    env.insert("API_TIMEOUT_MS".to_owned(), "3000000".to_owned());
    env.insert(
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_owned(),
        "1".to_owned(),
    );
    apply(&mut env, extra);
    let window = |model: &str| {
        session
            .windows
            .get(&crate::service::models::context_key(model))
            .copied()
    };
    let for_claude = |model: &str| format_model_for_claude(model, window(model));
    let primary = for_claude(&session.models.primary);
    let subagent = for_claude(&session.models.subagent);
    let fast = for_claude(&session.models.fast);
    let set = |env: &mut Vars, key: &str, value: String| {
        env.insert(key.to_owned(), value);
    };
    set(&mut env, "ANTHROPIC_AUTH_TOKEN", session.api_key.to_owned());
    set(
        &mut env,
        "ANTHROPIC_BASE_URL",
        session.anthropic_base.to_owned(),
    );
    set(&mut env, "ANTHROPIC_MODEL", primary.clone());
    set(&mut env, "ANTHROPIC_DEFAULT_OPUS_MODEL", primary);
    set(&mut env, "ANTHROPIC_DEFAULT_SONNET_MODEL", subagent.clone());
    set(&mut env, "CLAUDE_CODE_SUBAGENT_MODEL", subagent);
    set(&mut env, "ANTHROPIC_DEFAULT_HAIKU_MODEL", fast);
    // Z.ai's Claude Code guide sets the compact window to the model's context window
    // (`1000000` for a 1M model); with no window known, Claude Code keeps its own.
    if let Some(n) = window(&session.models.primary) {
        set(&mut env, "CLAUDE_CODE_AUTO_COMPACT_WINDOW", n.to_string());
    }
    if let Some(dir) = session.config_dir {
        set(&mut env, "CLAUDE_CONFIG_DIR", dir.to_owned());
    }
    env
}

/// Claude Code enables its 1M-context path only for ids ending in `[1m]`.
fn format_model_for_claude(model: &str, window: Option<u64>) -> String {
    let id = model.trim();
    if id.is_empty() || id.to_lowercase().ends_with("[1m]") {
        return id.to_owned();
    }
    if window.is_some_and(|n| n >= ONE_MILLION) {
        format!("{id}[1m]")
    } else {
        id.to_owned()
    }
}

/// Z.ai's Anthropic-compatible endpoint (`ZCLAUDE_ANTHROPIC_BASE_URL`, else under `ZCLAUDE_BASE_URL`).
#[must_use]
pub fn zai_anthropic_base(env: &Env) -> String {
    env.pick("ZCLAUDE_ANTHROPIC_BASE_URL").map_or_else(
        || format!("{}/api/anthropic", env.zai_api_base()),
        str::to_owned,
    )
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
    fn a_zai_session_sets_its_essentials_over_the_extra_lines() {
        let models = Models {
            primary: "glm-5.4".into(),
            subagent: "glm-5.1".into(),
            fast: "glm-5.3-flash".into(),
        };
        let base = vars(&[("ANTHROPIC_API_KEY", "sk-gone")]);
        let extra: Pairs = [("ANTHROPIC_MODEL", "wrong"), ("API_TIMEOUT_MS", "1")]
            .into_iter()
            .collect();
        let env = build_zai_env(
            &base,
            &extra,
            &ZaiSession {
                api_key: "k",
                anthropic_base: "https://z/api/anthropic",
                models: &models,
                config_dir: Some("/p/home"),
                // As Z.ai's overview publishes them (1M, 200K, 1M).
                windows: &[
                    ("glm-5.4", 1_000_000),
                    ("glm-5.1", 200_000),
                    ("glm-5.3-flash", 1_000_000),
                ]
                .into_iter()
                .map(|(id, n)| (id.to_owned(), n))
                .collect(),
            },
        );
        let get = |k: &str| env.get(k).map(String::as_str);
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("ANTHROPIC_MODEL"), Some("glm-5.4[1m]"));
        assert_eq!(get("ANTHROPIC_DEFAULT_SONNET_MODEL"), Some("glm-5.1"));
        assert_eq!(get("CLAUDE_CODE_SUBAGENT_MODEL"), Some("glm-5.1"));
        assert_eq!(
            get("ANTHROPIC_DEFAULT_HAIKU_MODEL"),
            Some("glm-5.3-flash[1m]")
        );
        assert_eq!(get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"), Some("1000000"));
        assert_eq!(
            get("API_TIMEOUT_MS"),
            Some("1"),
            "an extra line overrides the timeout, as in Node"
        );
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some("k"));
        assert_eq!(get("CLAUDE_CONFIG_DIR"), Some("/p/home"));
    }

    #[test]
    fn an_unknown_window_leaves_the_id_and_the_compact_window_alone() {
        assert_eq!(format_model_for_claude("glm-9", None), "glm-9");
        assert_eq!(format_model_for_claude("glm-9", Some(200_000)), "glm-9");
        assert_eq!(
            format_model_for_claude("glm-9", Some(1_000_000)),
            "glm-9[1m]"
        );
        assert_eq!(format_model_for_claude("glm-9[1M]", None), "glm-9[1M]");
        let models = Models {
            primary: "glm-9".into(),
            subagent: "glm-9".into(),
            fast: "glm-9".into(),
        };
        let env = build_zai_env(
            &Vars::new(),
            &Pairs::default(),
            &ZaiSession {
                api_key: "k",
                anthropic_base: "https://z",
                models: &models,
                config_dir: None,
                windows: &std::collections::BTreeMap::new(),
            },
        );
        assert_eq!(env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"), None);
    }

    #[test]
    fn blank_keys_are_not_overrides() {
        let found = overriding_auth_vars(&env_of(&vars(&[
            ("ANTHROPIC_API_KEY", "  "),
            ("ANTHROPIC_AUTH_TOKEN", "t"),
        ])));
        assert_eq!(found, ["ANTHROPIC_AUTH_TOKEN"]);
    }

    #[test]
    fn the_zai_endpoint_follows_the_base_override() {
        assert_eq!(
            zai_anthropic_base(&Env::default()),
            "https://api.z.ai/api/anthropic"
        );
        let env = Env::from_pairs([("ZCLAUDE_BASE_URL", "http://h:1//")]);
        assert_eq!(zai_anthropic_base(&env), "http://h:1/api/anthropic");
    }
}
