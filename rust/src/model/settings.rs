//! `~/.zclaude/settings`: zclaude's own dotenv file (Node's settings.js),
//! read only here. Only the user's file is ever read for settings that change
//! behaviour, never a project's `.zclaude/env` (a cloned repository must not
//! be able to switch checks off).

use crate::model::pairs::Pairs;
use crate::model::paths::Home;

/// The permission modes, in the order a switch cycles through them (Node's `PERMISSION_MODES`).
pub const PERMISSION_MODES: [&str; 4] = ["claude", "auto", "edits", "bypass"];

/// `~/.zclaude/settings` as Node reads it: dotenv lines, the same parser as every
/// other settings file (a file that cannot be read is empty here; the launcher's
/// layered read reports why).
#[must_use]
pub fn read(home: &Home) -> Pairs {
    let text = std::fs::read_to_string(home.root().join("settings")).unwrap_or_default();
    parse_dotenv(&text, "settings").0
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A quoted value, or `None` when the quote never closes or text follows it
/// (Node's `parseQuoted`); inside double quotes a backslash escapes.
fn parse_quoted(rest: &[char], quote: char) -> Option<String> {
    let mut out = String::new();
    let mut i = 1;
    while let Some(&ch) = rest.get(i) {
        if quote == '"'
            && ch == '\\'
            && let Some(&next) = rest.get(i + 1)
        {
            out.push(if next == 'n' { '\n' } else { next });
            i += 2;
            continue;
        }
        if ch == quote {
            let tail: String = rest.get(i + 1..).unwrap_or_default().iter().collect();
            let tail = tail.trim();
            return (tail.is_empty() || tail.starts_with('#')).then_some(out);
        }
        out.push(ch);
        i += 1;
    }
    None
}

fn strip_inline_comment(value: &str) -> &str {
    let cut = value
        .char_indices()
        .zip(value.chars().skip(1))
        .find(|((_, c), next)| c.is_whitespace() && *next == '#')
        .map(|((at, _), _)| at);
    cut.map_or(value, |at| value.get(..at).unwrap_or(value))
        .trim()
}

/// Dotenv text as values and warnings; never fails (Node's `parseDotenv`).
#[must_use]
pub fn parse_dotenv(text: &str, file: &str) -> (Pairs, Vec<String>) {
    let mut values = Pairs::default();
    let mut warnings = Vec::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (index, raw) in text.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let number = index + 1;
        let body = line.strip_prefix("export ").map_or(line, str::trim);
        let Some((key, rest)) = body.split_once('=') else {
            let shown: String = line.chars().take(40).collect();
            warnings.push(format!(
                "{file}:{number}: expected KEY=value, ignoring \"{shown}\""
            ));
            continue;
        };
        let (key, rest) = (key.trim(), rest.trim());
        if !valid_key(key) {
            warnings.push(format!("{file}:{number}: invalid variable name \"{key}\""));
            continue;
        }
        let chars: Vec<char> = rest.chars().collect();
        match chars.first() {
            Some(&quote @ ('"' | '\'')) => match parse_quoted(&chars, quote) {
                Some(value) => values.set(key, value),
                None => warnings.push(format!("{file}:{number}: unterminated quote for {key}")),
            },
            _ => values.set(key, strip_inline_comment(rest)),
        }
    }
    (values, warnings)
}

/// The permission mode new sessions start in (`claude` when unset or unknown).
#[must_use]
pub fn permission_mode(home: &Home) -> &'static str {
    let settings = read(home);
    let set = settings.get("ZCLAUDE_PERMISSION_MODE").unwrap_or_default();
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

/// Set (`Some`) or remove (`None`) one line of `~/.zclaude/settings`, keeping every other
/// line; the file is written 0644 as Node writes it.
pub fn set_value(home: &Home, key: &str, value: Option<&str>) -> std::io::Result<()> {
    let path = home.root().join("settings");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    crate::model::store::write_text_atomic(&path, &update_dotenv(&existing, key, value), 0o644)
}

/// Set the permission mode new sessions start in (`claude` removes the line,
/// leaving it to Claude Code).
pub fn set_permission_mode(home: &Home, mode: &str) -> std::io::Result<()> {
    if !PERMISSION_MODES.contains(&mode) {
        return Err(std::io::Error::other(format!(
            "\"{mode}\" is not a mode: one of {}.",
            PERMISSION_MODES.join(", ")
        )));
    }
    set_value(home, MODE_KEY, (mode != "claude").then_some(mode))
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
        assert_eq!(values.get("ZCLAUDE_MODEL"), Some("glm-5.4"));
        assert_eq!(values.get("ODD"), Some("x y"));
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
