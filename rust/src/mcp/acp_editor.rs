//! `zclaude setup editor --acp [--remove] [--force]`: point the editors that speak the Agent
//! Client Protocol at the unmodified `agy acp`. Zed reads `agent_servers` in its
//! `settings.json`; `JetBrains` AI Assistant reads `agent_servers` in `~/.jetbrains/acp.json`
//! (its documented custom-agent file, which asks for an absolute command path because the IDE
//! does not always inherit the shell's PATH). Both files are edited in place: every other byte
//! stays, comments included. An editor whose directory does not exist is not installed and is
//! skipped unless `--force` creates the file anyway.
//!
//! The login is the owner's own, made in `agy`'s own terminal flow; nothing here touches it.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::jsonc::{Edit, edit_path};
use crate::model::store;

/// The key under `agent_servers` (the name the editors show).
pub const ENTRY: &str = "Antigravity";

/// What happened to one editor's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Written,
    Unchanged,
    Removed,
    /// An entry of that name that is not `agy acp`: left alone.
    Foreign,
    /// The editor is not installed (no directory), and no `--force`.
    NotInstalled,
    /// `agy` was not found on the PATH, which this editor needs an absolute path for.
    NoAgy,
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

/// `agy` on the environment's PATH, as an absolute path.
#[must_use]
pub fn find_agy(env: &Env) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["agy.exe", "agy.cmd"]
    } else {
        &["agy"]
    };
    std::env::split_paths(env.pick("PATH")?)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|candidate| candidate.is_file())
}

fn entry(editor: Editor, command: &str) -> Value {
    match editor {
        Editor::Zed => json!({ "type": "custom", "command": command, "args": ["acp"] }),
        Editor::JetBrains => json!({ "command": command, "args": ["acp"] }),
    }
}

/// Whether an existing entry is `agy acp` (so ours to replace or remove).
fn is_agy_acp(value: &Value) -> bool {
    let stem = value
        .get("command")
        .and_then(Value::as_str)
        .and_then(|c| Path::new(c).file_stem())
        .and_then(|s| s.to_str());
    stem == Some("agy") && value.pointer("/args/0").and_then(Value::as_str) == Some("acp")
}

fn existing(text: &str) -> Option<Value> {
    crate::model::jsonc::parse(text)
        .and_then(|v| v.pointer(&format!("/agent_servers/{ENTRY}")).cloned())
}

/// Set or remove the entry in one editor's file.
fn apply(
    editor: Editor,
    env: &Env,
    remove: bool,
    force: bool,
) -> Result<(PathBuf, Change), String> {
    let file = path(editor, env);
    let before = std::fs::read_to_string(&file).ok();
    if remove && before.is_none() {
        return Ok((file, Change::Unchanged));
    }
    if !remove && before.is_none() && !force && !file.parent().is_some_and(Path::is_dir) {
        return Ok((file, Change::NotInstalled));
    }
    let text = before.unwrap_or_default();
    if let Some(found) = existing(&text)
        && !is_agy_acp(&found)
    {
        return Ok((file, Change::Foreign));
    }
    let raw = if remove {
        None
    } else {
        let command = match (find_agy(env), editor) {
            (Some(path), _) => path.to_string_lossy().into_owned(),
            (None, Editor::Zed) => "agy".to_owned(),
            (None, Editor::JetBrains) => return Ok((file, Change::NoAgy)),
        };
        Some(entry(editor, &command).to_string())
    };
    let (edited, edit) = edit_path(&text, &["agent_servers", ENTRY], raw.as_deref());
    let change = match edit {
        Edit::Set => Change::Written,
        Edit::Removed => Change::Removed,
        Edit::Unchanged => {
            let blank = text.trim().is_empty();
            if !blank && !crate::model::jsonc::parse(&text).is_some_and(|v| v.is_object()) {
                return Err(format!(
                    "{} is not a JSON object; left alone",
                    file.display()
                ));
            }
            Change::Unchanged
        }
    };
    if matches!(change, Change::Written | Change::Removed) {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        store::write_text_atomic(&file, &edited, 0o644)
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok((file, change))
}

/// Both editors, in the order reported.
///
/// # Errors
///
/// A file could not be written or is not a JSON object.
pub fn run(env: &Env, remove: bool, force: bool) -> Result<Vec<(Editor, PathBuf, Change)>, String> {
    [Editor::Zed, Editor::JetBrains]
        .into_iter()
        .map(|editor| {
            apply(editor, env, remove, force).map(|(file, change)| (editor, file, change))
        })
        .collect()
}

/// `zclaude setup editor --acp [--remove] [--force]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let remove = parsed.flag("remove");
    let done = run(env, remove, parsed.flag("force")).map_err(CliError::internal)?;
    for (editor, file, change) in &done {
        let what = match change {
            Change::Written => format!("`agy acp` is set in {}.", file.display()),
            Change::Unchanged => "already as wanted.".to_owned(),
            Change::Removed => format!("`agy acp` removed from {}.", file.display()),
            Change::Foreign => format!(
                "{} has an Antigravity entry that is not `agy acp`; left alone.",
                file.display()
            ),
            Change::NotInstalled => "not found (add --force to write the file anyway).".to_owned(),
            Change::NoAgy => {
                "needs the absolute path of `agy`, which is not on the PATH.".to_owned()
            }
        };
        cli::info(&format!("  {}: {what}", editor.label()));
    }
    cli::success(if remove {
        "ACP entries removed."
    } else {
        "Pick Antigravity in the editor's agent panel; sign in with `agy` first if you have not."
    });
    Ok(cli::exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZED: &str = "// Zed settings\n{\n  \"theme\": \"One Dark\", // keep\n  \"agent_servers\": {\n    \"Other\": { \"command\": \"o\" }\n  },\n  \"vim_mode\": true\n}\n";

    fn scratch() -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("agy"), "#!/bin/sh\n").unwrap();
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            ("PATH", bin.to_str().unwrap()),
        ]);
        (dir, env)
    }

    fn zed_file(dir: &Path) -> PathBuf {
        dir.join(".config/zed/settings.json")
    }

    #[test]
    #[cfg(unix)]
    fn zed_gets_the_entry_with_every_other_byte_kept_and_loses_it_cleanly() {
        let (dir, env) = scratch();
        std::fs::create_dir_all(zed_file(dir.path()).parent().unwrap()).unwrap();
        std::fs::write(zed_file(dir.path()), ZED).unwrap();
        let done = run(&env, false, false).unwrap();
        assert_eq!(done[0].2, Change::Written);
        let text = std::fs::read_to_string(zed_file(dir.path())).unwrap();
        assert!(text.starts_with("// Zed settings\n{\n  \"theme\": \"One Dark\", // keep\n"));
        assert!(text.contains("\"vim_mode\": true") && text.contains("\"Other\""));
        let value = crate::model::jsonc::parse(&text).unwrap();
        let agy = dir.path().join("bin/agy");
        assert_eq!(
            value["agent_servers"]["Antigravity"],
            json!({"type":"custom","command":agy,"args":["acp"]})
        );
        assert_eq!(run(&env, false, false).unwrap()[0].2, Change::Unchanged);
        assert_eq!(std::fs::read_to_string(zed_file(dir.path())).unwrap(), text);
        assert_eq!(run(&env, true, false).unwrap()[0].2, Change::Removed);
        assert_eq!(std::fs::read_to_string(zed_file(dir.path())).unwrap(), ZED);
    }

    #[test]
    #[cfg(unix)]
    fn a_missing_editor_is_skipped_until_forced_and_jetbrains_needs_an_absolute_path() {
        let (dir, env) = scratch();
        let skipped = run(&env, false, false).unwrap();
        assert!(skipped.iter().all(|(_, _, c)| *c == Change::NotInstalled));
        assert!(!dir.path().join(".config").exists() && !dir.path().join(".jetbrains").exists());
        let forced = run(&env, false, true).unwrap();
        assert!(forced.iter().all(|(_, _, c)| *c == Change::Written));
        let jb: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".jetbrains/acp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(jb["agent_servers"]["Antigravity"]["args"], json!(["acp"]));
        assert!(
            jb["agent_servers"]["Antigravity"]["command"]
                .as_str()
                .unwrap()
                .starts_with('/')
        );
        let gone = run(&env, true, false).unwrap();
        assert!(gone.iter().all(|(_, _, c)| *c == Change::Removed));
        // With agy off the PATH, Zed falls back to the bare name and JetBrains refuses.
        let bare = Env::from_pairs([("HOME", dir.path().to_str().unwrap()), ("PATH", "")]);
        let out = run(&bare, false, true).unwrap();
        assert_eq!((out[0].2, out[1].2), (Change::Written, Change::NoAgy));
    }

    #[test]
    #[cfg(unix)]
    fn someone_elses_antigravity_entry_stays() {
        let (dir, env) = scratch();
        let file = zed_file(dir.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let theirs = "{\"agent_servers\":{\"Antigravity\":{\"command\":\"mine\",\"args\":[]}}}";
        std::fs::write(&file, theirs).unwrap();
        assert_eq!(run(&env, false, false).unwrap()[0].2, Change::Foreign);
        assert_eq!(run(&env, true, false).unwrap()[0].2, Change::Foreign);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
    }
}
