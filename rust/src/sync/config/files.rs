//! Reading the synced set off this machine and writing a synced entry back onto it.
//! A file is read whole and hashed as it travels (home paths as `${HOME}`, credentials
//! stripped from settings); a symlink is its target, never followed.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{Map, Value};

use super::manifest::{self, Entry};
use super::paths::{
    CONFLICT_MARK, HOME_TOKEN, claude_dir, entry_name, expand_json, expand_path, expand_text,
    is_text, keep_local_auth, local_relative, mode_of, set_mode, settings_entries, settings_key,
    slug_of, strip_auth, synced, tokenise_json, tokenise_path, tokenise_text,
};
use crate::sync::error::{Result, SyncError};

/// One synced path as it is on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    /// The content as it travels: tokenised text, or the bytes of a binary file.
    pub content: Vec<u8>,
    pub mode: u32,
    pub link: bool,
    /// The file's modification time in milliseconds (of `settings.json` for its entries).
    pub mtime: i64,
}

/// The synced set on this machine, by entry name.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub entries: Vec<(String, Local)>,
    /// Paths that exist but could not be read this round: left alone, neither pushed nor applied.
    pub unreadable: Vec<String>,
}

impl Snapshot {
    #[must_use]
    pub fn get(&self, entry: &str) -> Option<&Local> {
        self.entries
            .iter()
            .find(|(p, _)| p == entry)
            .map(|(_, l)| l)
    }
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The synced set under `~/.claude` (or `$CLAUDE_CONFIG_DIR`), by entry name.
#[must_use]
pub fn scan(env: &crate::model::env::Env) -> Snapshot {
    let root = claude_dir(env);
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .unwrap_or_default()
        .to_owned();
    let mut out = Snapshot::default();
    if !root.is_dir() {
        return out;
    }
    let settings = root.join("settings.json");
    match std::fs::read(&settings).map(|b| (b, mode_of(&settings), mtime_ms(&settings))) {
        Ok((bytes, mode, mtime)) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                for key in settings_entries(&value) {
                    let name = key.trim_start_matches("settings.json#");
                    let item = value.get(name).cloned().unwrap_or(Value::Null);
                    // A credential never leaves: the environment object without its auth keys.
                    let clean = if name == "env" {
                        super::paths::strip_env(&item)
                    } else {
                        strip_auth(&item)
                    };
                    let travelled = tokenise_json(&clean, &home);
                    out.entries.push((
                        key,
                        Local {
                            content: travelled.to_string().into_bytes(),
                            mode,
                            link: false,
                            mtime,
                        },
                    ));
                }
            }
            Err(error) => {
                tracing::warn!(%error, "settings.json is not JSON; its keys are not synced this round");
                out.unreadable.push("settings.json".into());
            }
        },
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, "settings.json could not be read; its keys are not synced this round");
            out.unreadable.push("settings.json".into());
        }
        Err(_) => {}
    }
    {
        let name = "CLAUDE.md";
        take_file(&root, &root.join(name), name, &home, &mut out);
    }
    for tree in [
        "agents",
        "commands",
        "rules",
        "output-styles",
        "workflows",
        "themes",
        "hooks",
        "skills",
    ] {
        walk(&root, &root.join(tree), tree, &home, &mut out, 0);
    }
    let projects = root.join("projects");
    if let Ok(slugs) = std::fs::read_dir(&projects) {
        for slug in slugs.flatten() {
            let slug_name = slug.file_name().to_string_lossy().into_owned();
            let relative = format!("projects/{slug_name}/memory");
            walk(
                &root,
                &projects.join(&slug_name).join("memory"),
                &relative,
                &home,
                &mut out,
                0,
            );
        }
    }
    out
}

/// One file, by its path relative to the root, when it is synced and readable.
fn take_file(root: &Path, path: &Path, relative: &str, home: &str, out: &mut Snapshot) {
    let entry = entry_name(relative, home);
    if !synced(&entry) {
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        match std::fs::read_link(path) {
            Ok(target) => {
                let target = target.display().to_string();
                let travelled = tokenise_path(&target, home);
                out.entries.push((
                    entry,
                    Local {
                        content: travelled.into_bytes(),
                        mode: mode_of(path),
                        link: true,
                        mtime: mtime_ms(path),
                    },
                ));
            }
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "a link could not be read; not synced this round");
                out.unreadable.push(entry);
            }
        }
        return;
    }
    if !meta.is_file() {
        return;
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            let content = as_travelled(&bytes, home);
            out.entries.push((
                entry,
                Local {
                    content,
                    mode: mode_of(path),
                    link: false,
                    mtime: mtime_ms(path),
                },
            ));
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "a synced file could not be read; left alone this round");
            out.unreadable.push(entry);
        }
    }
    let _ = root;
}

/// Bytes as they travel: text has its home paths tokenised, anything with a NUL byte is left as it is.
#[must_use]
pub fn as_travelled(bytes: &[u8], home: &str) -> Vec<u8> {
    if !is_text(bytes) {
        return bytes.to_vec();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => tokenise_text(text, home).into_bytes(),
        Err(_) => bytes.to_vec(),
    }
}

fn walk(root: &Path, dir: &Path, relative: &str, home: &str, out: &mut Snapshot, depth: u32) {
    if depth > 32 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for path in children {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if name == ".DS_Store" || name == ".trash" || name.contains(CONFLICT_MARK) {
            continue;
        }
        let child = format!("{relative}/{name}");
        let entry = entry_name(&child, home);
        if !synced(&entry) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            walk(root, &path, &child, home, out, depth + 1);
        } else {
            take_file(root, &path, &child, home, out);
        }
    }
}

/// The file an entry is on this machine.
#[must_use]
pub fn local_file(env: &crate::model::env::Env, entry: &str) -> Option<PathBuf> {
    if !synced(entry) {
        return None;
    }
    if settings_key(entry).is_some() {
        return Some(claude_dir(env).join("settings.json"));
    }
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .unwrap_or_default();
    let relative = local_relative(entry, home);
    // The name is used as a path: nothing may climb out of the directory.
    if relative.split('/').any(|p| p == ".." || p.is_empty()) || relative.starts_with('/') {
        return None;
    }
    Some(claude_dir(env).join(relative))
}

/// The conflict copy's name for a file: `<stem>.conflict-<machine>-<UTC><extension>`, where
/// `machine` is the machine whose version the copy holds.
#[must_use]
pub fn conflict_name(file: &str, machine: &str, at_ms: i64) -> String {
    let path = Path::new(file);
    let stem = path
        .file_stem()
        .map_or_else(|| file.to_owned(), |s| s.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .map_or(".md".to_owned(), |e| format!(".{}", e.to_string_lossy()));
    let tag: String = machine
        .to_lowercase()
        .strip_suffix(".local")
        .unwrap_or(&machine.to_lowercase())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let tag = if tag.is_empty() {
        "here".to_owned()
    } else {
        tag
    };
    let utc: String = crate::model::time::iso(at_ms)
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .collect();
    format!("{stem}{CONFLICT_MARK}{tag}-{utc}{ext}")
}

/// The file's path under the Claude directory, for the record.
#[must_use]
pub fn under_claude(env: &crate::model::env::Env, file: &Path) -> String {
    let root = claude_dir(env);
    file.strip_prefix(root.as_path())
        .map_or_else(|_| file.display().to_string(), |r| r.display().to_string())
}

/// Make this machine hold `entry`: the content (as it travels, expanded for here), or delete it.
/// Returns what was done, for the round's report.
pub fn apply(
    env: &crate::model::env::Env,
    entry: &str,
    given: Option<&Entry>,
    content: &[u8],
) -> Result<String> {
    let Some(file) = local_file(env, entry) else {
        return Err(SyncError::local(format!(
            "{entry} is not a path this zclaude syncs"
        )));
    };
    let Some(key) = settings_key(entry) else {
        return write_file(env, entry, given, content, &file);
    };
    apply_settings(&file, key, given.map(|_| content), &home_of(env))
}

fn home_of(env: &crate::model::env::Env) -> String {
    env.get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .unwrap_or_default()
        .to_owned()
}

fn write_file(
    env: &crate::model::env::Env,
    entry: &str,
    given: Option<&Entry>,
    content: &[u8],
    file: &Path,
) -> Result<String> {
    let home = home_of(env);
    let Some(given) = given else {
        return Ok(remove(file, entry));
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| SyncError::local(format!("could not make {}: {e}", parent.display())))?;
    }
    if given.link {
        let _ = std::fs::remove_file(file);
        let target = String::from_utf8_lossy(content).into_owned();
        #[cfg(unix)]
        std::os::unix::fs::symlink(expand_path(&target, &home), file)
            .map_err(|e| SyncError::local(format!("could not link {}: {e}", file.display())))?;
        return Ok(format!("{entry} linked"));
    }
    let bytes = expand_bytes(content, &home);
    write_bytes(file, &bytes, given.mode)
        .map_err(|e| SyncError::local(format!("could not write {}: {e}", file.display())))?;
    set_mode(file, given.mode);
    Ok(format!("{entry} updated"))
}

/// Bytes as they live here: `${HOME}` in text is this machine's home directory.
#[must_use]
pub fn expand_bytes(content: &[u8], home: &str) -> Vec<u8> {
    match std::str::from_utf8(content) {
        Ok(text) if is_text(content) => expand_text(text, home).into_bytes(),
        _ => content.to_vec(),
    }
}

fn remove(file: &Path, entry: &str) -> String {
    let _ = std::fs::remove_file(file);
    if let Some(parent) = file.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    format!("{entry} removed")
}

fn write_bytes(file: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let tmp = file.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        crate::model::time::now_ms()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    let mut handle = options.open(&tmp)?;
    std::io::Write::write_all(&mut handle, bytes)?;
    drop(handle);
    let result = std::fs::rename(&tmp, file);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// One key of `settings.json` set (the local credential keys kept) or removed.
fn apply_settings(file: &Path, key: &str, value: Option<&[u8]>, home: &str) -> Result<String> {
    let entry = format!("settings.json#{key}");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let mut settings: Map<String, Value> = serde_json::from_str(&text)
        .ok()
        .and_then(|v: Value| v.as_object().cloned())
        .unwrap_or_default();
    if !text.trim().is_empty() && settings.is_empty() {
        // A file that is not JSON is a person's edit in progress: never overwritten from the vault.
        return Err(SyncError::local(
            "settings.json is not JSON; it was left alone",
        ));
    }
    let Some(value) = value else {
        if settings.remove(key).is_some() {
            write_settings(file, &settings)?;
        }
        return Ok(format!("{entry} removed"));
    };
    let parsed: Value = serde_json::from_slice(value)
        .map_err(|e| SyncError::local(format!("the vault's {entry} is not JSON: {e}")))?;
    let expanded = expand_json(&parsed, home);
    let merged = keep_local_auth(&expanded, settings.get(key));
    settings.insert(key.to_owned(), merged);
    write_settings(file, &settings)?;
    Ok(format!("{entry} updated"))
}

fn write_settings(file: &Path, settings: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SyncError::local(e.to_string()))?;
    }
    let mode = if file.exists() { mode_of(file) } else { 0o644 };
    let text = serde_json::to_string_pretty(&Value::Object(settings.clone()))
        .map_err(|e| SyncError::local(e.to_string()))?
        + "\n";
    write_bytes(file, text.as_bytes(), mode).map_err(|e| SyncError::local(e.to_string()))
}

/// A slug as this machine names it, for tests of the mapping.
#[must_use]
pub fn slug_here(home: &str) -> String {
    slug_of(home)
}

#[must_use]
pub fn is_home_token(path: &str) -> bool {
    path.starts_with(HOME_TOKEN)
}

/// A digest of the modification times of the synced set (no file is read): the watch's local
/// fingerprint, so a change the watcher missed still starts a round at the next tick.
#[must_use]
pub fn fingerprint(env: &crate::model::env::Env) -> String {
    let root = claude_dir(env);
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut note = |relative: String| {
        if synced(&entry_name(&relative, home)) {
            lines.push(format!("{relative}:{}", mtime_ms(&root.join(&relative))));
        }
    };
    note("settings.json".to_owned());
    note("CLAUDE.md".to_owned());
    for tree in [
        "agents",
        "commands",
        "rules",
        "output-styles",
        "workflows",
        "themes",
        "hooks",
        "skills",
    ] {
        stamp_tree(&root, tree, &mut note);
    }
    if let Ok(slugs) = std::fs::read_dir(root.join("projects")) {
        for slug in slugs.flatten() {
            let slug = slug.file_name().to_string_lossy().into_owned();
            stamp_tree(&root, &format!("projects/{slug}/memory"), &mut note);
        }
    }
    lines.sort();
    lines.dedup();
    manifest::sha256(lines.join("\n").as_bytes())[..16].to_owned()
}

fn stamp_tree(root: &Path, relative: &str, note: &mut impl FnMut(String)) {
    let Ok(entries) = std::fs::read_dir(root.join(relative)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".DS_Store" || name == ".trash" || name.contains(CONFLICT_MARK) {
            continue;
        }
        let child = format!("{relative}/{name}");
        if std::fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_dir()) {
            stamp_tree(root, &child, note);
        } else {
            note(child);
        }
    }
}
