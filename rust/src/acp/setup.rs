//! `cdeck setup editor --acp [--remove] [--force]`: put `cdeck acp` into the editors that speak
//! the Agent Client Protocol. Zed reads `agent_servers` in its `settings.json`; `JetBrains` AI
//! Assistant reads `agent_servers` in `~/.jetbrains/acp.json` (its documented custom-agent file).
//! Both files are edited in place: every other byte stays, comments included. An editor whose
//! directory does not exist is not installed and is skipped unless `--force` creates the file
//! anyway.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::jsonc::{Edit, edit_path};
use crate::model::store;

/// The key under `agent_servers`, which is the name the editors show.
pub const ENTRY: &str = "cdeck";
/// The entry that earlier versions made, for one agent alone. That agent is a harness of cdeck's
/// now, so ours takes its place.
const BEFORE: (&str, &str) = ("Antigravity", "agy");

/// What happened to one editor's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Written,
    Unchanged,
    Removed,
    /// An entry of that name that is not ours: left alone.
    Foreign,
    /// The editor is not installed (no directory), and no `--force`.
    NotInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    Zed,
    JetBrains,
}

impl Editor {
    const fn label(self) -> &'static str {
        match self {
            Self::Zed => "Zed",
            Self::JetBrains => "JetBrains",
        }
    }
}

fn home_of(env: &Env) -> PathBuf {
    env.pick("HOME")
        .map(PathBuf::from)
        .or_else(crate::model::paths::real_home)
        .unwrap_or_default()
}

/// The editor's config file.
#[must_use]
pub fn path(editor: Editor, env: &Env) -> PathBuf {
    let home = home_of(env);
    match editor {
        Editor::JetBrains => home.join(".jetbrains").join("acp.json"),
        Editor::Zed => {
            if cfg!(windows) {
                return env
                    .pick("APPDATA")
                    .map_or_else(|| home.join("AppData/Roaming"), PathBuf::from)
                    .join("Zed")
                    .join("settings.json");
            }
            env.pick("XDG_CONFIG_HOME")
                .map_or_else(|| home.join(".config"), PathBuf::from)
                .join("zed")
                .join("settings.json")
        }
    }
}

fn entry(editor: Editor, program: &Path) -> Value {
    let command = program.to_string_lossy();
    match editor {
        Editor::Zed => json!({ "type": "custom", "command": command, "args": ["acp"] }),
        Editor::JetBrains => json!({ "command": command, "args": ["acp"] }),
    }
}

/// Whether an existing entry runs `<program> acp`, whichever arguments follow.
fn runs_acp(value: &Value, program: &str) -> bool {
    let stem = value
        .get("command")
        .and_then(Value::as_str)
        .and_then(|c| Path::new(c).file_stem())
        .and_then(|s| s.to_str());
    stem == Some(program) && value.pointer("/args/0").and_then(Value::as_str) == Some("acp")
}

fn existing(text: &str, name: &str) -> Option<Value> {
    crate::model::jsonc::parse(text)
        .and_then(|v| v.pointer(&format!("/agent_servers/{name}")).cloned())
}

/// `text` without the entry of earlier versions.
fn without_before(text: &str) -> String {
    let (name, program) = BEFORE;
    if existing(text, name).is_some_and(|found| runs_acp(&found, program)) {
        edit_path(text, &["agent_servers", name], None).0
    } else {
        text.to_owned()
    }
}

/// Set or remove the entry in one editor's file. `program`: what the editor starts; nothing to
/// remove it.
fn apply(
    editor: Editor,
    env: &Env,
    program: Option<&Path>,
    force: bool,
) -> Result<(PathBuf, Change), String> {
    let file = path(editor, env);
    let before = std::fs::read_to_string(&file).ok();
    if program.is_none() && before.is_none() {
        return Ok((file, Change::Unchanged));
    }
    if before.is_none() && !force && !file.parent().is_some_and(Path::is_dir) {
        return Ok((file, Change::NotInstalled));
    }
    let before = before.unwrap_or_default();
    let is_object = crate::model::jsonc::parse(&before).is_some_and(|v| v.is_object());
    if !before.trim().is_empty() && !is_object {
        return Err(format!(
            "{} is not a JSON object; left alone",
            file.display()
        ));
    }
    let old = existing(&before, ENTRY);
    if old.as_ref().is_some_and(|found| !runs_acp(found, ENTRY)) {
        return Ok((file, Change::Foreign));
    }
    let raw = match (program, old) {
        // An account or a harness that was written into it stays.
        (Some(program), Some(mut entry)) => {
            if let Some(entry) = entry.as_object_mut() {
                entry.insert("command".to_owned(), json!(program.to_string_lossy()));
            }
            Some(entry)
        }
        (Some(program), None) => Some(entry(editor, program)),
        (None, _) => None,
    };
    let raw = raw.map(|entry| entry.to_string());
    let (edited, edit) = edit_path(
        &without_before(&before),
        &["agent_servers", ENTRY],
        raw.as_deref(),
    );
    if edited == before {
        return Ok((file, Change::Unchanged));
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    store::write_text_atomic(&file, &edited, 0o644)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let change = if program.is_none() || edit == Edit::Removed {
        Change::Removed
    } else {
        Change::Written
    };
    Ok((file, change))
}

/// Both editors, in the order reported.
///
/// # Errors
///
/// A file could not be written or is not a JSON object.
pub fn run(
    env: &Env,
    program: Option<&Path>,
    force: bool,
) -> Result<Vec<(Editor, PathBuf, Change)>, String> {
    [Editor::Zed, Editor::JetBrains]
        .into_iter()
        .map(|editor| {
            apply(editor, env, program, force).map(|(file, change)| (editor, file, change))
        })
        .collect()
}

/// `cdeck setup editor --acp [--remove] [--force]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let program = (!parsed.flag("remove"))
        .then(std::env::current_exe)
        .transpose()?;
    let done = run(env, program.as_deref(), parsed.flag("force")).map_err(CliError::internal)?;
    for (editor, file, change) in &done {
        let what = match change {
            Change::Written => format!("`cdeck acp` is set in {}.", file.display()),
            Change::Unchanged => "already as wanted.".to_owned(),
            Change::Removed => format!("`cdeck acp` removed from {}.", file.display()),
            Change::Foreign => format!(
                "{} has a cdeck entry that is not `cdeck acp`; left alone.",
                file.display()
            ),
            Change::NotInstalled => "not found (add --force to write the file anyway).".to_owned(),
        };
        cli::info(&format!("  {}: {what}", editor.label()));
    }
    cli::success(if program.is_none() {
        "ACP entries removed."
    } else {
        "Pick cdeck in the editor's agent panel."
    });
    Ok(cli::exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZED: &str = "// Zed settings\n{\n  \"theme\": \"One Dark\", // keep\n  \"agent_servers\": {\n    \"Other\": { \"command\": \"o\" }\n  },\n  \"vim_mode\": true\n}\n";
    const PROGRAM: &str = "/opt/bin/cdeck";

    fn scratch() -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
        (dir, env)
    }

    /// Zed's file with `text` in it.
    fn zed(env: &Env, text: &str) -> PathBuf {
        let file = path(Editor::Zed, env);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    fn install(env: &Env) -> Change {
        run(env, Some(Path::new(PROGRAM)), false).unwrap()[0].2
    }

    #[test]
    #[cfg(unix)]
    fn zed_gets_the_entry_with_every_other_byte_kept_and_loses_it_cleanly() {
        let (_dir, env) = scratch();
        let file = zed(&env, ZED);
        let read = || std::fs::read_to_string(&file).unwrap();
        assert_eq!(install(&env), Change::Written);
        let text = read();
        assert!(text.starts_with("// Zed settings\n{\n  \"theme\": \"One Dark\", // keep\n"));
        assert!(text.contains("\"vim_mode\": true") && text.contains("\"Other\""));
        assert_eq!(
            crate::model::jsonc::parse(&text).unwrap()["agent_servers"]["cdeck"],
            json!({"type":"custom","command":PROGRAM,"args":["acp"]})
        );
        assert_eq!(install(&env), Change::Unchanged);
        assert_eq!(read(), text);
        assert_eq!(run(&env, None, false).unwrap()[0].2, Change::Removed);
        assert_eq!(read(), ZED);
    }

    #[test]
    #[cfg(unix)]
    fn a_missing_editor_is_skipped_until_forced() {
        let (dir, env) = scratch();
        let program = Some(Path::new(PROGRAM));
        let skipped = run(&env, program, false).unwrap();
        assert!(skipped.iter().all(|(_, _, c)| *c == Change::NotInstalled));
        assert!(!dir.path().join(".config").exists() && !dir.path().join(".jetbrains").exists());
        let forced = run(&env, program, true).unwrap();
        assert!(forced.iter().all(|(_, _, c)| *c == Change::Written));
        let text = std::fs::read_to_string(dir.path().join(".jetbrains/acp.json")).unwrap();
        let written: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            written["agent_servers"]["cdeck"],
            json!({"command":PROGRAM,"args":["acp"]})
        );
    }

    #[test]
    #[cfg(unix)]
    fn what_others_wrote_stays_and_the_entry_of_before_goes() {
        let (_dir, env) = scratch();
        let theirs = r#"{"agent_servers":{"cdeck":{"command":"mine","args":[]}}}"#;
        let file = zed(&env, theirs);
        assert_eq!(install(&env), Change::Foreign);
        assert_eq!(run(&env, None, false).unwrap()[0].2, Change::Foreign);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);

        // An account that was written behind it stays when the program has moved.
        let with = r#"{"agent_servers":{"cdeck":{"command":"/old/cdeck","args":["acp","--account","a"]},"Antigravity":{"command":"/b/agy","args":["acp"]}}}"#;
        let file = zed(&env, with);
        assert_eq!(install(&env), Change::Written);
        let text = std::fs::read_to_string(&file).unwrap();
        let servers = crate::model::jsonc::parse(&text).unwrap()["agent_servers"].clone();
        assert_eq!(
            servers,
            json!({"cdeck":{"command":PROGRAM,"args":["acp","--account","a"]}})
        );
        // One of that name that somebody made otherwise is theirs.
        let other = r#"{"agent_servers":{"Antigravity":{"command":"mine","args":["acp"]}}}"#;
        let file = zed(&env, other);
        assert_eq!(install(&env), Change::Written);
        assert!(std::fs::read_to_string(&file).unwrap().contains("mine"));
        zed(&env, "[1]");
        assert!(run(&env, None, false).is_err());
    }
}
