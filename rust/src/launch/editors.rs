//! The one editor setting zclaude writes: Claude Code's process wrapper
//! (vscode/settings.js). The extension starts every session through
//! `claudeCode.claudeProcessWrapper` when it is set and reads it afresh for
//! each session, so writing it into each editor's user settings makes the
//! editor follow `zclaude use` from the next session on, with no reload.
//!
//! The file is JSONC and people keep comments in it, so it is edited in place:
//! only the property's own text changes (Node's jsonc-parser reformats the
//! edited range as well; this leaves every other byte alone).

use std::path::{Path, PathBuf};

use crate::model::store;

use crate::launch::envs::Vars;
use crate::launch::shims::WRAPPER_SHIM;

pub const WRAPPER_SETTING: &str = "claudeCode.claudeProcessWrapper";

/// VS Code-shaped editors: label and the directory name under the user's config.
const EDITORS: [(&str, &str); 5] = [
    ("VS Code", "Code"),
    ("VS Code Insiders", "Code - Insiders"),
    ("Cursor", "Cursor"),
    ("Windsurf", "Windsurf"),
    ("VSCodium", "VSCodium"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Set,
    Unchanged,
    Removed,
    /// Somebody else's wrapper: theirs, left alone.
    Foreign,
}

impl Outcome {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Unchanged => "unchanged",
            Self::Removed => "removed",
            Self::Foreign => "foreign",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorResult {
    pub label: &'static str,
    pub path: PathBuf,
    pub outcome: Outcome,
}

/// An editor's user settings file, where its machine-scoped settings live.
fn settings_path(vars: &Vars, data_dir: &str) -> PathBuf {
    let home = vars
        .get("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(crate::model::paths::real_home)
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        return home
            .join("Library/Application Support")
            .join(data_dir)
            .join("User/settings.json");
    }
    if cfg!(windows) {
        // The editors keep user settings under %APPDATA% (roaming).
        return vars
            .get("APPDATA")
            .filter(|a| !a.is_empty())
            .map_or_else(|| home.join("AppData/Roaming"), PathBuf::from)
            .join(data_dir)
            .join("User/settings.json");
    }
    let config = vars
        .get("XDG_CONFIG_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from);
    config.join(data_dir).join("User/settings.json")
}

/// Whether a wrapper path is zclaude's, and so ours to replace or remove: it ends in the
/// wrapper's own file name.
fn is_our_wrapper(value: &str) -> bool {
    let last = value.rsplit(['/', '\\']).next().unwrap_or(value);
    last == WRAPPER_SHIM
}

/// One property of the top-level object: its key and where its text lies.
struct Prop {
    key: String,
    start: usize,
    value_start: usize,
    value_end: usize,
    /// The byte after the value's trailing comma, when there is one.
    comma_end: Option<usize>,
}

struct Scan {
    open: usize,
    close: usize,
    props: Vec<Prop>,
}

struct Scanner<'a> {
    text: &'a str,
    at: usize,
}

impl Scanner<'_> {
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_trivia(&mut self) {
        while let Some(b) = self.byte() {
            let rest = self.text.get(self.at..).unwrap_or_default();
            if b.is_ascii_whitespace() {
                self.at += 1;
            } else if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                self.at += rest.find("*/").map_or(rest.len(), |end| end + 2);
            } else {
                break;
            }
        }
    }

    /// Past a string literal; `self.at` is on its opening quote.
    fn skip_string(&mut self) -> Option<()> {
        self.at += 1;
        while let Some(b) = self.byte() {
            self.at += 1;
            match b {
                b'\\' => self.at += 1,
                b'"' => return Some(()),
                _ => {}
            }
        }
        None
    }

    /// Past one value of any kind.
    fn skip_value(&mut self) -> Option<()> {
        match self.byte()? {
            b'"' => self.skip_string(),
            b'{' | b'[' => self.skip_nested(),
            _ => {
                while let Some(b) = self.byte() {
                    if b == b',' || b == b'}' || b == b']' || b.is_ascii_whitespace() || b == b'/' {
                        break;
                    }
                    self.at += 1;
                }
                Some(())
            }
        }
    }

    fn skip_nested(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            self.skip_trivia();
            match self.byte()? {
                b'"' => self.skip_string()?,
                b'{' | b'[' => {
                    depth += 1;
                    self.at += 1;
                }
                b'}' | b']' => {
                    depth = depth.checked_sub(1)?;
                    self.at += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                _ => self.at += 1,
            }
        }
    }
}

/// The top-level object's properties, or `None` when the text is not an object.
fn scan(text: &str) -> Option<Scan> {
    let mut s = Scanner { text, at: 0 };
    s.skip_trivia();
    let open = s.at;
    (s.byte()? == b'{').then_some(())?;
    s.at += 1;
    let mut props: Vec<Prop> = Vec::new();
    loop {
        s.skip_trivia();
        match s.byte()? {
            b'}' => {
                return Some(Scan {
                    open,
                    close: s.at,
                    props,
                });
            }
            b'"' => {
                let start = s.at;
                s.skip_string()?;
                let key: String = serde_json::from_str(text.get(start..s.at)?).ok()?;
                s.skip_trivia();
                (s.byte()? == b':').then_some(())?;
                s.at += 1;
                s.skip_trivia();
                let value_start = s.at;
                s.skip_value()?;
                let value_end = s.at;
                s.skip_trivia();
                let comma_end = (s.byte()? == b',').then(|| {
                    s.at += 1;
                    s.at
                });
                props.push(Prop {
                    key,
                    start,
                    value_start,
                    value_end,
                    comma_end,
                });
            }
            _ => return None,
        }
    }
}

/// The indentation a file already uses, so an inserted line matches it.
fn indent_of(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            let rest = line.trim_start_matches([' ', '\t']);
            let lead = line.get(..line.len() - rest.len())?;
            (!lead.is_empty() && rest.starts_with('"')).then(|| lead.to_owned())
        })
        .unwrap_or_else(|| "    ".to_owned())
}

fn quoted(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn insert_property(text: &str, scan: &Scan, wrapper: &str) -> String {
    let line = format!(
        "{}{}: {}",
        indent_of(text),
        quoted(WRAPPER_SETTING),
        quoted(wrapper)
    );
    let (head, tail) = match scan.props.last() {
        None => {
            let inner_start = scan.open + 1;
            return format!(
                "{}\n{line}\n{}",
                text.get(..inner_start).unwrap_or_default(),
                text.get(scan.close..).unwrap_or_default()
            );
        }
        Some(last) => match last.comma_end {
            Some(after) => (after, format!("\n{line},")),
            None => (last.value_end, format!(",\n{line}")),
        },
    };
    format!(
        "{}{tail}{}",
        text.get(..head).unwrap_or_default(),
        text.get(head..).unwrap_or_default()
    )
}

fn remove_property(text: &str, scan: &Scan, index: usize) -> Option<String> {
    let prop = scan.props.get(index)?;
    let line_start = text.get(..prop.start)?.rfind('\n').map_or(0, |n| n + 1);
    let alone = text.get(line_start..prop.start)?.trim().is_empty();
    let from = if alone { line_start } else { prop.start };
    let after = prop.comma_end.unwrap_or(prop.value_end);
    let rest = text.get(after..)?;
    let to = if alone && rest.trim_start_matches([' ', '\t']).starts_with('\n') {
        after + (rest.len() - rest.trim_start_matches([' ', '\t']).len()) + 1
    } else {
        after
    };
    let mut out = format!("{}{}", text.get(..from)?, text.get(to..)?);
    if prop.comma_end.is_none()
        && let Some(previous) = index.checked_sub(1).and_then(|i| scan.props.get(i))
        && let Some(comma) = previous.comma_end
    {
        // The last property goes, so the comma that separated it goes too.
        out.replace_range(comma - 1..comma, "");
    }
    Some(out)
}

/// The settings text with the wrapper set to `wrapper`, or removed with `None`.
/// A wrapper somebody else set is theirs: the text comes back unchanged.
#[must_use]
pub fn with_wrapper(text: &str, wrapper: Option<&str>) -> (String, Outcome) {
    let source = if text.trim().is_empty() { "{}\n" } else { text };
    let Some(scan) = scan(source) else {
        return (text.to_owned(), Outcome::Unchanged);
    };
    let found = scan.props.iter().position(|p| p.key == WRAPPER_SETTING);
    let current = found.and_then(|i| scan.props.get(i)).map(|p| {
        let raw = source.get(p.value_start..p.value_end).unwrap_or_default();
        serde_json::from_str::<String>(raw).ok()
    });
    match current {
        Some(Some(value)) if !is_our_wrapper(&value) && !value.is_empty() => {
            return (text.to_owned(), Outcome::Foreign);
        }
        Some(None) => return (text.to_owned(), Outcome::Foreign),
        Some(Some(value)) if Some(value.as_str()) == wrapper => {
            return (text.to_owned(), Outcome::Unchanged);
        }
        None if wrapper.is_none() => return (text.to_owned(), Outcome::Unchanged),
        _ => {}
    }
    match (wrapper, found) {
        (Some(new), None) => (insert_property(source, &scan, new), Outcome::Set),
        (Some(new), Some(i)) => {
            let Some(p) = scan.props.get(i) else {
                return (text.to_owned(), Outcome::Unchanged);
            };
            let edited = format!(
                "{}{}{}",
                source.get(..p.value_start).unwrap_or_default(),
                quoted(new),
                source.get(p.value_end..).unwrap_or_default()
            );
            (edited, Outcome::Set)
        }
        (None, Some(i)) => remove_property(source, &scan, i).map_or_else(
            || (text.to_owned(), Outcome::Unchanged),
            |out| (out, Outcome::Removed),
        ),
        (None, None) => (text.to_owned(), Outcome::Unchanged),
    }
}

/// One installed editor's wrapper setting, as its user settings file holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperSetting {
    pub label: &'static str,
    pub path: PathBuf,
    /// The setting's value: `None` when the file does not set it.
    pub value: Option<String>,
    /// Whether the value is zclaude's wrapper (a path ending in the wrapper's file name).
    pub ours: bool,
}

/// What every installed editor's settings say about the wrapper, without changing a byte.
#[must_use]
pub fn wrapper_settings(vars: &Vars) -> Vec<WrapperSetting> {
    EDITORS
        .iter()
        .filter_map(|(label, data_dir)| {
            let path = settings_path(vars, data_dir);
            if !path.parent().is_some_and(Path::exists) {
                return None;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let value = scan(&text).and_then(|scan| {
                let prop = scan.props.iter().find(|p| p.key == WRAPPER_SETTING)?;
                serde_json::from_str::<String>(text.get(prop.value_start..prop.value_end)?).ok()
            });
            let ours = value.as_deref().is_some_and(is_our_wrapper);
            Some(WrapperSetting {
                label,
                path,
                value,
                ours,
            })
        })
        .collect()
}

/// Point every installed editor at the wrapper, or take it away with `None`. An
/// editor is installed when its user settings directory exists; a settings file
/// that does not yet exist there is created.
#[must_use]
pub fn point_editors_at(wrapper: Option<&Path>, vars: &Vars) -> Vec<EditorResult> {
    let wrapper = wrapper.map(|w| w.to_string_lossy().into_owned());
    let mut results = Vec::new();
    for (label, data_dir) in EDITORS {
        let path = settings_path(vars, data_dir);
        if !path.parent().is_some_and(Path::exists) {
            continue;
        }
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        let (text, outcome) = with_wrapper(&before, wrapper.as_deref());
        if text != before
            && matches!(outcome, Outcome::Set | Outcome::Removed)
            && let Err(error) = store::write_text_atomic(&path, &text, 0o644)
        {
            tracing::warn!(path = %path.display(), %error, "editor settings not written");
            continue;
        }
        results.push(EditorResult {
            label,
            path,
            outcome,
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wrapper as setup writes it on this platform (`.exe` on Windows, `shims::WRAPPER_SHIM`).
    const W: &str = if cfg!(windows) {
        "/h/.zclaude/bin/claude-vscode-wrapper.exe"
    } else {
        "/h/.zclaude/bin/claude-vscode-wrapper"
    };
    const OLD: &str = if cfg!(windows) {
        "/old/.zclaude/bin/claude-vscode-wrapper.exe"
    } else {
        "/old/.zclaude/bin/claude-vscode-wrapper"
    };

    fn set(text: &str) -> String {
        with_wrapper(text, Some(W)).0
    }

    #[test]
    fn inserts_with_the_files_own_indent_and_leaves_the_rest_alone() {
        assert_eq!(
            set(""),
            format!("{{\n    \"{WRAPPER_SETTING}\": \"{W}\"\n}}\n")
        );
        assert_eq!(set("{}\n"), set(""));
        let two = "{\n  \"a\": 1,\n  \"b\": [1,2]\n}\n";
        assert_eq!(
            set(two),
            format!("{{\n  \"a\": 1,\n  \"b\": [1,2],\n  \"{WRAPPER_SETTING}\": \"{W}\"\n}}\n")
        );
        let commented = "{\n\t// hi\n\t\"a\": 1, // x\n}\n";
        let after = set(commented);
        assert!(after.contains("// hi") && after.contains("// x") && after.contains("\"a\": 1,"));
    }

    #[test]
    fn replaces_our_old_path_and_leaves_a_foreign_one() {
        let old = format!("{{\n  \"a\": 1,\n  \"{WRAPPER_SETTING}\": \"{OLD}\",\n  \"b\": 2\n}}\n");
        assert_eq!(
            set(&old),
            format!("{{\n  \"a\": 1,\n  \"{WRAPPER_SETTING}\": \"{W}\",\n  \"b\": 2\n}}\n")
        );
        let foreign = format!("{{\n \"{WRAPPER_SETTING}\": \"/usr/bin/x\"\n}}");
        assert_eq!(
            with_wrapper(&foreign, Some(W)),
            (foreign.clone(), Outcome::Foreign)
        );
        assert_eq!(with_wrapper(&foreign, None), (foreign, Outcome::Foreign));
    }

    #[test]
    fn the_same_wrapper_is_unchanged_and_removal_takes_the_comma_with_it() {
        let present = set("{\n  \"a\": 1\n}\n");
        assert_eq!(
            with_wrapper(&present, Some(W)),
            (present.clone(), Outcome::Unchanged)
        );
        assert_eq!(
            with_wrapper(&present, None),
            ("{\n  \"a\": 1\n}\n".to_owned(), Outcome::Removed)
        );
        let middle =
            format!("{{\n  \"a\": 1,\n  \"{WRAPPER_SETTING}\": \"{W}\",\n  \"b\": 2\n}}\n");
        assert_eq!(
            with_wrapper(&middle, None),
            (
                "{\n  \"a\": 1,\n  \"b\": 2\n}\n".to_owned(),
                Outcome::Removed
            )
        );
        let only = format!("{{\n  \"{WRAPPER_SETTING}\": \"{W}\"\n}}\n");
        assert_eq!(
            with_wrapper(&only, None),
            ("{\n}\n".to_owned(), Outcome::Removed)
        );
        assert_eq!(
            with_wrapper("{\"a\":1}", None),
            ("{\"a\":1}".to_owned(), Outcome::Unchanged)
        );
    }

    #[test]
    fn only_our_own_file_name_is_our_wrapper() {
        assert!(is_our_wrapper(W));
        assert!(is_our_wrapper(&format!("C:\\h\\bin\\{WRAPPER_SHIM}")));
        assert!(!is_our_wrapper("/h/bin/claude-vscode-wrapper.exe.bak"));
        assert!(!is_our_wrapper("/h/bin/my-claude-vscode-wrapper"));
        assert!(!is_our_wrapper("/h/bin/claude-vscode-wrapper-2"));
    }

    #[test]
    fn text_that_is_not_an_object_is_never_rewritten() {
        for text in ["[1]", "{ \"a\": ", "nonsense"] {
            assert_eq!(
                with_wrapper(text, Some(W)),
                (text.to_owned(), Outcome::Unchanged)
            );
        }
    }

    #[test]
    fn only_installed_editors_are_touched() {
        let dir = tempfile::tempdir().unwrap();
        let vars: Vars = [
            ("HOME".to_owned(), dir.path().to_string_lossy().into_owned()),
            (
                "XDG_CONFIG_HOME".to_owned(),
                dir.path().join("cfg").to_string_lossy().into_owned(),
            ),
        ]
        .into_iter()
        .collect();
        let code = settings_path(&vars, "Code");
        std::fs::create_dir_all(code.parent().unwrap()).unwrap();
        let wrapper = Path::new(W);
        let done = point_editors_at(Some(wrapper), &vars);
        assert_eq!(done.len(), 1);
        assert_eq!(
            done.first().map(|r| (r.label, r.outcome)),
            Some(("VS Code", Outcome::Set))
        );
        assert!(std::fs::read_to_string(&code).unwrap().contains(W));
        let removed = point_editors_at(None, &vars);
        assert_eq!(removed.first().map(|r| r.outcome), Some(Outcome::Removed));
    }
}
