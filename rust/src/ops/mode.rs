//! `mode`: the permission mode every session zclaude starts runs in (Node's
//! mode-commands.js). `claude` leaves it to Claude Code, `auto` is auto mode,
//! `edits` is Accept edits and `bypass` is bypass-permissions. Kept in
//! `~/.zclaude/settings` only, never a project's file.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::paths::Home;
use crate::model::settings::{self, PERMISSION_MODES};
use serde_json::{Value, json};

/// What each mode means, in a line.
#[must_use]
pub fn mode_text(mode: &str) -> &'static str {
    match mode {
        "auto" => "auto mode: actions are checked, and the risky ones are refused",
        "edits" => "Accept edits: file edits run without asking, everything else asks",
        "bypass" => "bypass permissions: nothing asks and nothing is checked, for any model",
        _ => "left to Claude Code's own settings",
    }
}

/// `{mode, text, modes, next}`, as `zclaude mode --json` prints it.
fn body(mode: &str) -> Value {
    json!({
        "mode": mode,
        "text": mode_text(mode),
        "modes": PERMISSION_MODES,
        "next": settings::next_permission_mode(mode),
    })
}

fn not_a_mode(wanted: &str) -> ApiError {
    ApiError::invalid(format!("\"{wanted}\" is not a mode."))
        .with_hint(format!("One of: {}, next.", PERMISSION_MODES.join(", ")))
}

/// `GET mode`.
pub(crate) fn get(home: &Home) -> Value {
    body(settings::permission_mode(home))
}

/// `PUT mode {mode}`: a mode, or `next` to cycle.
pub(crate) fn put(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let wanted = call.field("mode").unwrap_or_default();
    let current = settings::permission_mode(ctx.home);
    let target = if wanted == "next" {
        settings::next_permission_mode(current)
    } else {
        PERMISSION_MODES
            .iter()
            .copied()
            .find(|m| *m == wanted)
            .ok_or_else(|| not_a_mode(wanted))?
    };
    settings::set_permission_mode(ctx.home, target)
        .map_err(|e| ApiError::internal(format!("could not write the settings file: {e}")))?;
    tracing::info!(mode = target, "permission mode set");
    (ctx.emit)(json!({ "kind": "mode", "mode": target }));
    Ok(body(target))
}

#[cfg(test)]
mod tests {
    use crate::model::env::Env;

    use super::*;

    const NODE_SETTINGS: &str =
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/ops/settings"));

    fn put_mode(home: &Home, mode: &str) -> Reply {
        let env = Env::default();
        let emit = |_: Value| {};
        let ctx = Ctx {
            home,
            env: &env,
            emit: &emit,
        };
        put(&ctx, &Call::new("PUT", "mode", json!({ "mode": mode })))
    }

    #[test]
    fn setting_a_mode_writes_the_bytes_node_writes() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let done = put_mode(&home, "edits").unwrap();
        assert_eq!(done.get("next"), Some(&json!("bypass")));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("settings")).unwrap(),
            NODE_SETTINGS
        );
    }

    #[test]
    fn a_settings_file_with_other_lines_keeps_them_as_node_does() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let file = dir.path().join("settings");
        std::fs::write(
            &file,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/settings.filled.before"
            )),
        )
        .unwrap();
        put_mode(&home, "auto").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/settings.filled.after"
            ))
        );
        put_mode(&home, "claude").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/settings.filled.claude"
            ))
        );
    }

    #[test]
    fn next_cycles_and_claude_removes_the_line_but_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(dir.path().join("settings"), "ZCLAUDE_MODEL=glm-5.4\n").unwrap();
        assert_eq!(
            put_mode(&home, "next").unwrap().get("mode"),
            Some(&json!("auto"))
        );
        assert_eq!(
            put_mode(&home, "next").unwrap().get("mode"),
            Some(&json!("edits"))
        );
        put_mode(&home, "claude").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("settings")).unwrap(),
            "ZCLAUDE_MODEL=glm-5.4\n"
        );
        assert_eq!(get(&home).get("mode"), Some(&json!("claude")));
    }

    #[test]
    fn an_unknown_mode_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let error = put_mode(&home, "yolo").unwrap_err();
        assert_eq!(error.message, "\"yolo\" is not a mode.");
        assert_eq!(
            error.hint.as_deref(),
            Some("One of: claude, auto, edits, bypass, next.")
        );
        assert!(!dir.path().join("settings").exists());
    }

    #[test]
    fn get_has_node_s_four_keys() {
        let dir = tempfile::tempdir().unwrap();
        let body = get(&Home::at(dir.path()));
        let keys: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["mode", "text", "modes", "next"]);
    }
}
