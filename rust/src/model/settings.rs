//! `~/.zclaude/settings`: zclaude's own dotenv file (Node's settings.js),
//! read only here. Only the user's file is ever read for settings that change
//! behaviour, never a project's `.zclaude/env` (a cloned repository must not
//! be able to switch checks off).

use std::collections::BTreeMap;

use crate::model::paths::Home;

/// The permission modes, in the order a switch cycles through them (Node's `PERMISSION_MODES`).
pub const PERMISSION_MODES: [&str; 4] = ["claude", "auto", "edits", "bypass"];

/// The file's `KEY=value` lines (quotes and an `export ` prefix removed, comments skipped).
#[must_use]
pub fn read(home: &Home) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(home.root().join("settings")).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("export ").unwrap_or(line).split_once('='))
        .map(|(key, value)| {
            let value = value.trim();
            let unquoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or_else(|| value.split(" #").next().unwrap_or(value).trim());
            (key.trim().to_owned(), unquoted.to_owned())
        })
        .collect()
}

/// The permission mode new sessions start in (`claude` when unset or unknown).
#[must_use]
pub fn permission_mode(home: &Home) -> &'static str {
    let set = read(home)
        .get("ZCLAUDE_PERMISSION_MODE")
        .cloned()
        .unwrap_or_default();
    PERMISSION_MODES
        .iter()
        .copied()
        .find(|m| *m == set)
        .unwrap_or("claude")
}

/// The key `zclaude mode` keeps its choice under.
const MODE_KEY: &str = "ZCLAUDE_PERMISSION_MODE";

const FILE_HEADER: &str = "# managed by zclaude (https://github.com/gramini-tech/zclaude)\n# Model choices for Claude Code on the Z.ai GLM Coding Plan.\n# Credentials never live here; this file is safe to commit.";

/// The mode after `mode`, for a switch that cycles (Node's `nextPermissionMode`).
#[must_use]
pub fn next_permission_mode(mode: &str) -> &'static str {
    let at = PERMISSION_MODES
        .iter()
        .position(|m| *m == mode)
        .map_or(0, |i| i + 1);
    PERMISSION_MODES
        .get(at % PERMISSION_MODES.len())
        .copied()
        .unwrap_or("claude")
}

/// Node's `formatValue`: quoted when empty or holding whitespace, `#`, quotes or a backslash.
fn format_value(value: &str) -> String {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || "#\"'\\".contains(c))
    {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        return format!("\"{escaped}\"");
    }
    value.to_owned()
}

/// Node's `updateDotenv` for one key: the first line for it is replaced in
/// place (later duplicates dropped), other lines are kept, a missing key is
/// appended, `None` removes it; an empty result starts with the file header.
#[must_use]
pub fn update_dotenv(existing: &str, key: &str, value: Option<&str>) -> String {
    let mut lines: Vec<&str> = existing
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut out: Vec<String> = Vec::new();
    let mut pending = true;
    for raw in lines {
        let line = raw.trim();
        let body = line.strip_prefix("export ").map_or(line, str::trim);
        let named = body
            .find('=')
            .filter(|eq| *eq > 0 && !line.starts_with('#'))
            .and_then(|eq| body.get(..eq))
            .map(str::trim);
        if named == Some(key) {
            if pending && let Some(value) = value {
                out.push(format!("{key}={}", format_value(value)));
            }
            pending = false;
            continue;
        }
        out.push(raw.to_owned());
    }
    if out.is_empty() {
        out.extend(FILE_HEADER.split('\n').map(str::to_owned));
    }
    if pending && let Some(value) = value {
        out.push(format!("{key}={}", format_value(value)));
    }
    format!("{}\n", out.join("\n"))
}

/// Set the permission mode new sessions start in (`claude` removes the line,
/// leaving it to Claude Code); the file is written 0644 as Node writes it.
pub fn set_permission_mode(home: &Home, mode: &str) -> std::io::Result<()> {
    if !PERMISSION_MODES.contains(&mode) {
        return Err(std::io::Error::other(format!(
            "\"{mode}\" is not a mode: one of {}.",
            PERMISSION_MODES.join(", ")
        )));
    }
    let path = home.root().join("settings");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let value = (mode != "claude").then_some(mode);
    crate::model::store::write_text_atomic(&path, &update_dotenv(&existing, MODE_KEY, value), 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_users_dotenv_and_the_mode_as_node_writes_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert_eq!(permission_mode(&home), "claude");
        std::fs::write(dir.path().join("settings"), "# managed by zclaude\nZCLAUDE_MODEL=\"glm-5.4\"\nexport ZCLAUDE_PERMISSION_MODE=edits # note\nODD='x y'\n").unwrap();
        let values = read(&home);
        assert_eq!(values["ZCLAUDE_MODEL"], "glm-5.4");
        assert_eq!(values["ODD"], "x y");
        assert_eq!(permission_mode(&home), "edits");
        std::fs::write(
            dir.path().join("settings"),
            "ZCLAUDE_PERMISSION_MODE=yolo\n",
        )
        .unwrap();
        assert_eq!(
            permission_mode(&home),
            "claude",
            "an unknown mode reads as claude"
        );
    }
}
