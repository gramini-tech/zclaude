//! The environment a Claude Code on a Z.ai profile runs with (Node's claude.js `buildZaiEnv`):
//! the extra lines first, the Z.ai essentials after so they win.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::model::pairs::Pairs;
use crate::providers::anthropic::HIJACK_KEYS;
use crate::providers::anthropic::launch::{pairs_from, vars_from};

type Vars = BTreeMap<String, String>;

/// A window this large or larger is Claude Code's 1M path (`[1m]` on the id).
const ONE_MILLION: u64 = 1_000_000;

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

/// What a Z.ai session needs of the launch.
struct Session<'a> {
    api_key: &'a str,
    anthropic_base: &'a str,
    primary: &'a str,
    subagent: &'a str,
    fast: &'a str,
    config_dir: Option<&'a str>,
    /// Context windows by model id (Z.ai's published table, or what was set in the console).
    windows: BTreeMap<String, u64>,
}

fn build(base: &Vars, extra: &Pairs, session: &Session<'_>) -> Vars {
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
    for (key, value) in extra.iter() {
        env.insert(key.to_owned(), value.to_owned());
    }
    let window = |model: &str| {
        session
            .windows
            .get(&crate::providers::catalog::context_key(model))
            .copied()
    };
    let for_claude = |model: &str| format_model_for_claude(model, window(model));
    let primary = for_claude(session.primary);
    let subagent = for_claude(session.subagent);
    let fast = for_claude(session.fast);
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
    if let Some(n) = window(session.primary) {
        set(&mut env, "CLAUDE_CODE_AUTO_COMPACT_WINDOW", n.to_string());
    }
    if let Some(dir) = session.config_dir {
        set(&mut env, "CLAUDE_CONFIG_DIR", dir.to_owned());
    }
    env
}

/// `declared`: `base`, `extra`, `apiKey`, `anthropicBase`, `models` (`primary`, `subagent`,
/// `fast`), `configDir` and `windows` (model id to tokens).
pub fn env(declared: &Value) -> Vec<(String, String)> {
    let text = |at: &str| {
        declared
            .pointer(at)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let session = Session {
        api_key: text("/apiKey"),
        anthropic_base: text("/anthropicBase"),
        primary: text("/models/primary"),
        subagent: text("/models/subagent"),
        fast: text("/models/fast"),
        config_dir: declared.get("configDir").and_then(Value::as_str),
        windows: declared
            .get("windows")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, n)| Some((id.clone(), n.as_u64()?)))
            .collect(),
    };
    build(
        &vars_from(declared.get("base")),
        &pairs_from(declared.get("extra")),
        &session,
    )
    .into_iter()
    .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn env_of(declared: &Value) -> BTreeMap<String, String> {
        env(declared).into_iter().collect()
    }

    #[test]
    fn a_zai_session_sets_its_essentials_over_the_extra_lines() {
        let declared = json!({
            "base": {"ANTHROPIC_API_KEY": "sk-gone"},
            "extra": {"ANTHROPIC_MODEL": "wrong", "API_TIMEOUT_MS": "1"},
            "apiKey": "k",
            "anthropicBase": "https://z/api/anthropic",
            "models": {"primary": "glm-5.4", "subagent": "glm-5.1", "fast": "glm-5.3-flash"},
            "configDir": "/p/home",
            // As Z.ai's overview publishes them (1M, 200K, 1M).
            "windows": {"glm-5.4": 1_000_000, "glm-5.1": 200_000, "glm-5.3-flash": 1_000_000},
        });
        let env = env_of(&declared);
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
        let env = env_of(&json!({
            "apiKey": "k", "anthropicBase": "https://z",
            "models": {"primary": "glm-9", "subagent": "glm-9", "fast": "glm-9"},
        }));
        assert_eq!(env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"), None);
    }
}
