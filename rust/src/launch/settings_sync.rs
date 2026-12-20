//! FOLD: duplicate of `accounts::settings_sync`, deleted at the fold
//!
//! A profile's `settings.json`, kept as a managed copy of the default one
//! (profiles/settings-sync.js).
//!
//! Claude Code reads user settings from `$CLAUDE_CONFIG_DIR/settings.json` and
//! nowhere else, so every profile needs that file to carry the user's hooks,
//! permissions, env and status line. It cannot be a symlink (Claude Code writes
//! it through a temp file and a rename). zclaude writes the copy and remembers
//! what it wrote (`settings.base.json` beside the profile's home); any
//! difference between the profile's file and that base is something Claude Code
//! wrote inside the profile, and is folded back into the default file before
//! the copy is refreshed. Paths that would hand a profile someone else's
//! credentials or endpoint are neither copied in nor folded back.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::paths::hex;
use crate::model::store;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::launch::pairs::Pairs;
use crate::launch::prepare::Provider;

const SETTINGS_FILE: &str = "settings.json";
const BASE_FILE: &str = "settings.base.json";
const INJECT_PREFIX: &str = "session-settings-";
const INJECT_KEEP_DAYS: u64 = 7;

/// Keys that would hand a profile someone else's credentials or endpoint.
const AUTH_ENV_KEYS: [&str; 6] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
];

/// Keys that would override the models a Z.ai profile is configured to use.
const MODEL_ENV_KEYS: [&str; 7] = [
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "API_TIMEOUT_MS",
];

type Path_ = Vec<String>;

/// The settings paths a provider never takes from, or gives back to, the default file.
fn private_paths(provider: Provider) -> Vec<Path_> {
    let mut keys: Vec<&str> = AUTH_ENV_KEYS.to_vec();
    if provider == Provider::Zai {
        keys.extend(MODEL_ENV_KEYS);
    }
    let mut paths: Vec<Path_> = keys
        .into_iter()
        .map(|k| vec!["env".to_owned(), k.to_owned()])
        .collect();
    if provider == Provider::Zai {
        paths.push(vec!["model".to_owned()]);
    }
    paths
}

fn is_private(path: &[String], privates: &[Path_]) -> bool {
    privates.iter().any(|hidden| path.starts_with(hidden))
}

/// The default settings with a profile's private paths removed.
fn filter_settings(settings: &Value, provider: Provider) -> Value {
    let mut out = if settings.is_object() {
        settings.clone()
    } else {
        Value::Object(Map::new())
    };
    for path in private_paths(provider) {
        let Some((key, parents)) = path.split_last() else {
            continue;
        };
        let parent = match parents.first() {
            Some(first) => out.get_mut(first),
            None => Some(&mut out),
        };
        if let Some(Value::Object(map)) = parent {
            map.shift_remove(key);
        }
    }
    if out
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
        && let Some(map) = out.as_object_mut()
    {
        map.shift_remove("env");
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
struct Change {
    path: Path_,
    /// `None` is a deletion.
    value: Option<Value>,
}

/// Every leaf where `next` differs from `base`. Objects are walked; anything
/// else, arrays included, is compared whole, because a permissions list edited
/// in a profile is one decision rather than a set of positions.
fn diff_settings(base: &Value, next: &Value, path: &[String]) -> Vec<Change> {
    if let (Value::Object(b), Value::Object(n)) = (base, next) {
        let mut keys: Vec<&String> = b.keys().collect();
        keys.extend(n.keys().filter(|k| !b.contains_key(*k)));
        return keys
            .into_iter()
            .flat_map(|key| {
                let here: Path_ = path.iter().cloned().chain([key.clone()]).collect();
                match (b.get(key), n.get(key)) {
                    (_, None) => vec![Change {
                        path: here,
                        value: None,
                    }],
                    (None, Some(v)) => vec![Change {
                        path: here,
                        value: Some(v.clone()),
                    }],
                    (Some(old), Some(new)) => diff_settings(old, new, &here),
                }
            })
            .collect();
    }
    // Compared as JSON text, as JavaScript's JSON.stringify does: key order counts.
    #[allow(clippy::cmp_owned)]
    if base.to_string() == next.to_string() {
        Vec::new()
    } else {
        vec![Change {
            path: path.to_vec(),
            value: Some(next.clone()),
        }]
    }
}

/// `target` with each change applied, creating objects on the way down.
fn apply_changes(target: &Value, changes: &[Change]) -> Value {
    let mut out = if target.is_object() {
        target.clone()
    } else {
        Value::Object(Map::new())
    };
    for change in changes {
        let Some((last, parents)) = change.path.split_last() else {
            continue;
        };
        let mut node = &mut out;
        for key in parents {
            let Value::Object(map) = node else { break };
            let entry = map
                .entry(key.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            node = entry;
        }
        if let Value::Object(map) = node {
            match &change.value {
                None => {
                    map.shift_remove(last);
                }
                Some(value) => {
                    map.insert(last.clone(), value.clone());
                }
            }
        }
    }
    out
}

fn serialise(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

enum Read {
    Missing,
    Unparseable,
    Json(Value),
}

fn read_json(path: &Path) -> Read {
    match fs::read_to_string(path) {
        Err(_) => Read::Missing,
        Ok(text) => serde_json::from_str(&text).map_or(Read::Unparseable, Read::Json),
    }
}

/// Write through the temp file and the rename, keeping the mode the file had.
fn write_atomic(path: &Path, text: &str, fallback_mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(path).map_or(fallback_mode, |m| m.permissions().mode() & 0o777);
    store::write_text_atomic(path, text, mode)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced {
    pub path: PathBuf,
    pub folded: Vec<String>,
    pub error: Option<String>,
}

/// Bring a profile's `settings.json` in line with the default one, folding back
/// whatever was changed inside the profile since the last sync.
pub fn sync_settings(
    default_dir: &Path,
    config_dir: &Path,
    profile_root: &Path,
    provider: Provider,
) -> io::Result<Synced> {
    let source_path = default_dir.join(SETTINGS_FILE);
    let home_path = config_dir.join(SETTINGS_FILE);
    let base_path = profile_root.join(BASE_FILE);
    let mut result = Synced {
        path: home_path.clone(),
        folded: Vec::new(),
        error: None,
    };

    let mut source = match read_json(&source_path) {
        Read::Unparseable => {
            // Folding into, or copying from, a file that does not parse would lose
            // whatever the person is halfway through writing.
            result.error = Some(format!(
                "{} is not valid JSON; the profile keeps its last copy until it is.",
                source_path.display()
            ));
            return Ok(result);
        }
        Read::Missing => Value::Object(Map::new()),
        Read::Json(value) => value,
    };
    let privates = private_paths(provider);
    let linked = fs::symlink_metadata(&home_path).is_ok_and(|m| m.is_symlink());
    let home = if linked {
        Read::Missing
    } else {
        read_json(&home_path)
    };
    let base = read_json(&base_path);
    let base_text = fs::read_to_string(&base_path).ok();

    if let (Read::Json(home), Read::Json(base)) = (&home, &base)
        && home.is_object()
        && base.is_object()
    {
        let changes: Vec<Change> = diff_settings(base, home, &[])
            .into_iter()
            .filter(|c| !is_private(&c.path, &privates))
            .collect();
        if !changes.is_empty() {
            source = apply_changes(&source, &changes);
            write_atomic(&source_path, &serialise(&source), 0o644)?;
            result.folded = changes.iter().map(|c| c.path.join(".")).collect();
            tracing::info!(source = %source_path.display(), paths = ?result.folded, "settings changed inside a profile folded back");
        }
    }

    // A link here is someone's hand-made share; the managed copy replaces it.
    if linked {
        fs::remove_file(&home_path)?;
    }
    let next = serialise(&filter_settings(&source, provider));
    let current = if linked {
        None
    } else {
        fs::read_to_string(&home_path).ok()
    };
    // Written only when they differ: this runs on every launch of the profile.
    if current.as_deref() != Some(next.as_str()) {
        write_atomic(&home_path, &next, 0o600)?;
    }
    if base_text.as_deref() != Some(next.as_str()) {
        write_atomic(&base_path, &next, 0o600)?;
    }
    Ok(result)
}

/// The `--settings` file for values that must outrank every settings file of the
/// session, the project's included: the router's endpoint and token. Named by
/// its content, so two launches with two routers never share one file; files
/// older than a week are removed.
pub fn write_inject_settings(profile_root: &Path, inject: &Pairs) -> io::Result<Option<PathBuf>> {
    if inject.is_empty() {
        return Ok(None);
    }
    let env: Map<String, Value> = inject
        .iter()
        .map(|(k, v)| (k.to_owned(), Value::from(v)))
        .collect();
    let text = serialise(&serde_json::json!({ "env": env }));
    let digest = Sha256::digest(text.as_bytes());
    let name = format!(
        "{INJECT_PREFIX}{}.json",
        hex(digest.get(..6).unwrap_or_default())
    );
    remove_old_inject_files(profile_root, &name);
    let path = profile_root.join(&name);
    write_atomic(&path, &text, 0o600)?;
    Ok(Some(path))
}

/// Old files are litter, not state: a session reads this file when it starts and
/// its own environment carries the same values.
fn remove_old_inject_files(dir: &Path, keep: &str) {
    let limit = std::time::Duration::from_secs(INJECT_KEEP_DAYS * 24 * 3600);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == keep || !name.starts_with(INJECT_PREFIX) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age > limit);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn private_paths_are_filtered_per_provider() {
        let settings = json(
            r#"{"model":"opus","env":{"ANTHROPIC_API_KEY":"k","ANTHROPIC_MODEL":"m","KEEP":"1"},"hooks":{}}"#,
        );
        let anthropic = filter_settings(&settings, Provider::Anthropic);
        assert_eq!(
            anthropic.pointer("/env/ANTHROPIC_MODEL"),
            Some(&json("\"m\""))
        );
        assert!(anthropic.pointer("/env/ANTHROPIC_API_KEY").is_none());
        let zai = filter_settings(&settings, Provider::Zai);
        assert!(zai.get("model").is_none() && zai.pointer("/env/ANTHROPIC_MODEL").is_none());
        assert_eq!(zai.pointer("/env/KEEP"), Some(&json("\"1\"")));
        let bare = filter_settings(
            &json(r#"{"env":{"ANTHROPIC_API_KEY":"k"}}"#),
            Provider::Anthropic,
        );
        assert!(bare.get("env").is_none(), "an emptied env block goes");
    }

    #[test]
    fn diff_and_apply_round_trip_leaves_and_whole_arrays() {
        let base = json(r#"{"a":{"b":1,"c":[1,2]},"gone":true}"#);
        let next = json(r#"{"a":{"b":2,"c":[1,2,3]},"new":"x"}"#);
        let changes = diff_settings(&base, &next, &[]);
        let paths: Vec<String> = changes.iter().map(|c| c.path.join(".")).collect();
        assert_eq!(paths, ["a.b", "a.c", "gone", "new"]);
        let applied = apply_changes(&base, &changes);
        assert_eq!(
            applied.to_string(),
            r#"{"a":{"b":2,"c":[1,2,3]},"new":"x"}"#
        );
    }

    #[test]
    fn a_change_made_inside_the_profile_is_folded_back_then_the_copy_is_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let (default, root) = (dir.path().join("default"), dir.path().join("p"));
        let home = root.join("home");
        fs::create_dir_all(&default).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(
            default.join(SETTINGS_FILE),
            "{\n  \"theme\": \"dark\",\n  \"env\": {\n    \"ANTHROPIC_API_KEY\": \"k\"\n  }\n}\n",
        )
        .unwrap();
        let first = sync_settings(&default, &home, &root, Provider::Anthropic).unwrap();
        assert_eq!(first.folded, Vec::<String>::new());
        let copy = fs::read_to_string(home.join(SETTINGS_FILE)).unwrap();
        assert!(!copy.contains("ANTHROPIC_API_KEY") && copy.contains("dark"));
        assert_eq!(fs::read_to_string(root.join(BASE_FILE)).unwrap(), copy);
        fs::write(home.join(SETTINGS_FILE), copy.replace("dark", "light")).unwrap();
        let second = sync_settings(&default, &home, &root, Provider::Anthropic).unwrap();
        assert_eq!(second.folded, ["theme"]);
        let folded = fs::read_to_string(default.join(SETTINGS_FILE)).unwrap();
        assert!(
            folded.contains("light") && folded.contains("ANTHROPIC_API_KEY"),
            "the default keeps what the profile never saw"
        );
    }

    #[test]
    fn a_default_file_that_does_not_parse_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (default, root) = (dir.path().join("default"), dir.path().join("p"));
        fs::create_dir_all(&default).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        fs::write(default.join(SETTINGS_FILE), "{ half").unwrap();
        let result =
            sync_settings(&default, &root.join("home"), &root, Provider::Anthropic).unwrap();
        assert!(result.error.unwrap().contains("not valid JSON"));
        assert!(!root.join("home").join(SETTINGS_FILE).exists());
    }

    #[test]
    fn the_inject_file_is_named_by_its_content_and_old_ones_go() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("session-settings-old.json");
        fs::write(&old, "{}").unwrap();
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let inject: Pairs = [
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("ENABLE_TOOL_SEARCH", "true"),
        ]
        .into_iter()
        .collect();
        let path = write_inject_settings(dir.path(), &inject).unwrap().unwrap();
        assert_eq!(
            write_inject_settings(dir.path(), &inject).unwrap().unwrap(),
            path,
            "same content, same file"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("{\n  \"env\": {\n    \"ANTHROPIC_BASE_URL\""));
        assert!(!old.exists());
        assert!(
            write_inject_settings(dir.path(), &Pairs::default())
                .unwrap()
                .is_none()
        );
    }
}
