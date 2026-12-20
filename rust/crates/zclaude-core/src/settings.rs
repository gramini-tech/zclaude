//! `~/.zclaude/settings`: zclaude's own dotenv file (Node's settings.js),
//! read only here. Only the user's file is ever read for settings that change
//! behaviour, never a project's `.zclaude/env` (a cloned repository must not
//! be able to switch checks off).

use std::collections::BTreeMap;

use crate::paths::Home;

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
