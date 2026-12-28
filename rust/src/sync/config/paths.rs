//! Which files under `~/.claude` are synced, and how their paths and contents travel.
//!
//! The synced set: `settings.json` (one entry per top-level key, `settings.json#<key>`),
//! `CLAUDE.md`, every file under `agents/`, `commands/`, `rules/`, `output-styles/`,
//! `workflows/`, `themes/`, `hooks/` and `skills/`, and every project's auto-memory
//! `projects/<slug>/memory/`. A symlink is an entry of its own holding the target, never
//! followed. Each entry is named by its path under `~/.claude`, with the home directory
//! written `${HOME}`: a memory's slug is the project's absolute path with every
//! non-alphanumeric character a `-` (`-Users-me-work-x`), so it is stored
//! `projects/${HOME}-work-x/memory/...` and mapped to the other machine's home.
//!
//! Never synced: transcripts and history (`projects/*/` other than `memory/`,
//! `file-history/`, `history.jsonl`, `plans/`, `todos/`, `paste-cache/`, `tasks/`,
//! `session-env/`), `settings.local.json`, caches, account-bound files,
//! `patent-builder/`, `claude-skills/`, `skills/synced/`, `hooks/state/` (what hooks remember
//! about this machine's sessions), `__pycache__/`, anything in `.trash/`, and the conflict
//! copies this sync writes beside a file.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The trees under `~/.claude` whose every file is synced.
pub(super) const TREES: [&str; 8] = [
    "agents",
    "commands",
    "rules",
    "output-styles",
    "workflows",
    "themes",
    "hooks",
    "skills",
];

/// Environment settings that name a credential or where it is sent: never synced.
pub const AUTH_ENV: [&str; 7] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "ZAI_API_KEY",
];

/// Arrays in `settings.json` whose order carries no meaning, by their path from the root of the
/// file (`permissions.allow` is `allow` inside the `permissions` object): merged as sets when the
/// file changed on two machines, a member added on either side stays and one removed on a side
/// goes (`merge::settings`). Every other array is a list (hooks, for one): the whole value
/// is the unit, and two different versions of it conflict.
pub const SET_ARRAYS: [&str; 6] = [
    "permissions.allow",
    "permissions.deny",
    "permissions.ask",
    "permissions.additionalDirectories",
    "enabledMcpjsonServers",
    "disabledMcpjsonServers",
];

/// Whether the array at `path` (its keys from the root of `settings.json`) merges as a set.
#[must_use]
pub fn is_set_array(path: &[String]) -> bool {
    SET_ARRAYS.contains(&path.join(".").as_str())
}

/// The token a home path is stored as.
pub const HOME_TOKEN: &str = "${HOME}";
/// What a conflict copy's name carries before its extension.
pub const CONFLICT_MARK: &str = ".conflict-";

/// Where Claude Code keeps its files for this machine: `$CLAUDE_CONFIG_DIR`, else `$HOME/.claude`.
#[must_use]
pub fn claude_dir(env: &crate::model::env::Env) -> PathBuf {
    env.get("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.trim().is_empty())
        .map_or_else(|| home_dir(env).join(".claude"), PathBuf::from)
}

fn home_dir(env: &crate::model::env::Env) -> PathBuf {
    env.get("HOME")
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// The memory directories that are not a person's: the Claude desktop app's scratch workspaces.
#[must_use]
pub fn is_scratch_workspace(slug: &str) -> bool {
    slug.contains("-Library-Application-Support-Claude-scratch-workspaces-")
        && (slug.starts_with("-Users-") || slug.starts_with(HOME_TOKEN))
}

/// Whether a path inside a synced tree stays on this machine.
pub(super) fn skipped(rel: &str) -> bool {
    rel.split('/')
        .any(|p| [".DS_Store", ".trash", "__pycache__"].contains(&p) || p.contains(CONFLICT_MARK))
        || ["skills/synced", "hooks/state"].iter().any(|dir| {
            rel.strip_prefix(dir)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// Whether a path under `~/.claude` (as this module names entries, `${HOME}` allowed) is synced.
#[must_use]
pub fn synced(rel: &str) -> bool {
    if let Some(key) = settings_key(rel) {
        return !key.is_empty();
    }
    let (head, rest) = rel.split_once('/').unwrap_or((rel, ""));
    match head {
        "CLAUDE.md" => rest.is_empty(),
        "settings.json" => false, // per key, see [`settings_entries`]
        "projects" => {
            let Some((slug, tail)) = rest.split_once('/') else {
                return false;
            };
            !slug.is_empty()
                && !is_scratch_workspace(slug)
                && tail.strip_prefix("memory/").is_some_and(|r| !r.is_empty())
                && !skipped(rel)
        }
        tree if TREES.contains(&tree) => !rest.is_empty() && !skipped(rel),
        _ => false,
    }
}

/// Every top-level key of `settings.json` as entry names, in the file's order.
#[must_use]
pub fn settings_entries(settings: &Value) -> Vec<String> {
    settings
        .as_object()
        .map(|map| map.keys().map(|k| format!("settings.json#{k}")).collect())
        .unwrap_or_default()
}

/// The key of a `settings.json#<key>` entry.
#[must_use]
pub fn settings_key(entry: &str) -> Option<&str> {
    entry.strip_prefix("settings.json#")
}

/// An environment object with its credential-bearing keys removed (the value of `settings.json#env`).
#[must_use]
pub fn strip_env(env: &Value) -> Value {
    Value::Object(
        env.as_object()
            .map(|map| {
                map.iter()
                    .filter(|(k, _)| !AUTH_ENV.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), strip_auth(v)))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// A settings value with its credential-bearing environment keys removed, wherever an `env` object sits.
#[must_use]
pub fn strip_auth(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if k.as_str() == "env" {
                        let kept: Map<String, Value> = v
                            .as_object()
                            .map(|env| {
                                env.iter()
                                    .filter(|(name, _)| !AUTH_ENV.contains(&name.as_str()))
                                    .map(|(name, item)| (name.clone(), strip_auth(item)))
                                    .collect()
                            })
                            .unwrap_or_default();
                        (k.clone(), Value::Object(kept))
                    } else {
                        (k.clone(), strip_auth(v))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(strip_auth).collect()),
        other => other.clone(),
    }
}

/// The credential-bearing environment keys of the local `env` object, put back under a synced value's `env`.
#[must_use]
pub fn keep_local_auth(synced_value: &Value, local: Option<&Value>) -> Value {
    // For the `env` key the local value is the environment object itself.
    let local_auth: Vec<(String, Value)> = local
        .and_then(|l| l.get("env").or(Some(l)))
        .and_then(Value::as_object)
        .map(|env| {
            env.iter()
                .filter(|(k, _)| AUTH_ENV.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    let Some(map) = synced_value.as_object() else {
        return synced_value.clone();
    };
    let mut out = map.clone();
    // The value of the `env` key is the environment object itself; elsewhere credentials sit under an `env`.
    if let Some(env) = out.get_mut("env").and_then(Value::as_object_mut) {
        for (name, item) in local_auth {
            env.insert(name, item);
        }
    } else {
        for (name, item) in local_auth {
            out.insert(name, item);
        }
    }
    Value::Object(out)
}

/// An absolute path under the home directory as it travels: `${HOME}/...`, with `/` from Windows too;
/// anything else as it is.
#[must_use]
pub fn tokenise_path(path: &str, home: &str) -> String {
    let (given, base) = (forward(path, home), forward(home, home));
    match given.strip_prefix(base.as_str()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            // A command line that begins with a path keeps its arguments as they were written.
            if rest.contains(char::is_whitespace) {
                format!("{HOME_TOKEN}{}", &path[base.len()..])
            } else {
                format!("{HOME_TOKEN}{rest}")
            }
        }
        _ => path.to_owned(),
    }
}

/// A travelled path on this machine: `${HOME}` is its home directory, written with its own separator.
#[must_use]
pub fn expand_path(path: &str, home: &str) -> String {
    match path.strip_prefix(HOME_TOKEN) {
        Some(rest) if is_windows(home) && !rest.contains(char::is_whitespace) => {
            format!("{home}{}", rest.replace('/', "\\"))
        }
        Some(rest) => format!("{home}{rest}"),
        None => path.to_owned(),
    }
}

/// What a link points to, as it travels: a relative target from Windows with `/` as well.
#[must_use]
pub fn tokenise_link(target: &str, home: &str) -> String {
    tokenise_path(&forward(target, home), home)
}

/// Whether a home directory is written the Windows way.
fn is_windows(home: &str) -> bool {
    home.contains('\\')
}

/// A path with `/` where the machine that it comes from writes `\`.
fn forward(path: &str, home: &str) -> String {
    if is_windows(home) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

/// An entry's name from a file's path under `~/.claude`: a memory slug's home prefix becomes `${HOME}`.
#[must_use]
pub fn entry_name(relative_under_claude: &str, home: &str) -> String {
    let home_slug = crate::harness::slug_of(home);
    relative_under_claude
        .split('/')
        .map(|part| match part.strip_prefix(&home_slug) {
            Some(rest) if part != home_slug || !rest.is_empty() => format!("{HOME_TOKEN}{rest}"),
            _ if part == home_slug => HOME_TOKEN.to_owned(),
            _ => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// An entry's name as this machine's path under `~/.claude`: `${HOME}` becomes this machine's home slug.
#[must_use]
pub fn local_relative(entry: &str, home: &str) -> String {
    let home_slug = crate::harness::slug_of(home);
    entry
        .split('/')
        .map(|part| match part.strip_prefix(HOME_TOKEN) {
            Some(rest) => format!("{home_slug}{rest}"),
            None => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Every home path in a text replaced by `${HOME}` (the path as a whole, or followed by a slash).
#[must_use]
pub fn tokenise_text(text: &str, home: &str) -> String {
    if home.is_empty() || home == "/" {
        return text.to_owned();
    }
    replace_path(text, home, HOME_TOKEN)
}

/// `home` in a text replaced by `with` where it is a whole path: followed by a slash, the end,
/// or anything but a path character (`/Users/me` never matches inside `/Users/meother`).
#[must_use]
pub fn replace_path(text: &str, home: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let after = rest[at + home.len()..].chars().next();
        let whole = after.is_none_or(|c| {
            c == '/' || !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '+'))
        });
        out.push_str(&rest[..at]);
        if whole {
            out.push_str(with);
            rest = &rest[at + home.len()..];
        } else {
            out.push_str(home);
            rest = &rest[at + home.len()..];
        }
    }
    out.push_str(rest);
    out
}

#[must_use]
pub fn expand_text(text: &str, home: &str) -> String {
    text.replace(HOME_TOKEN, home)
}

/// Every string in a JSON value that is a home path, tokenised.
#[must_use]
pub fn tokenise_json(value: &Value, home: &str) -> Value {
    each_string(value, &|s| tokenise_path(s, home))
}

#[must_use]
pub fn expand_json(value: &Value, home: &str) -> Value {
    each_string(value, &|s| expand_path(s, home))
}

/// The value with each string in it changed; keys stay.
fn each_string(value: &Value, change: &impl Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => Value::String(change(s)),
        Value::Object(map) => {
            let changed = map.iter().map(|(k, v)| (k.clone(), each_string(v, change)));
            Value::Object(changed.collect())
        }
        Value::Array(items) => items.iter().map(|v| each_string(v, change)).collect(),
        other => other.clone(),
    }
}

/// Whether a file's bytes are text (so home paths in them travel tokenised).
#[must_use]
pub fn is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0)
}

/// The mode of a path's entry as stored: its permission bits.
#[must_use]
pub fn mode_of(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::symlink_metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0o644
    }
}

/// Set a file's permission bits.
pub fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(mut permissions) = std::fs::symlink_metadata(path).map(|m| m.permissions()) {
            permissions.set_mode(permissions.mode() & !0o777 | mode);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}
