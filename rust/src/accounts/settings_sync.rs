//! A profile's settings.json, kept as a managed copy of the default one.
//!
//! Claude Code reads user settings from `$CLAUDE_CONFIG_DIR/settings.json` and
//! nowhere else, so a profile needs that file to carry the user's hooks,
//! permissions, env and status line. It cannot be a symlink: Claude Code writes
//! the file with a temp file and a rename, which would replace the link with a
//! copy. So zclaude writes the copy and remembers what it wrote
//! (`settings.base.json` beside the profile's home). Next time, any difference
//! between the profile's file and that base is something Claude Code wrote inside
//! the profile, and it is folded back into the default settings.json before the
//! copy is refreshed. A settings `env` block outranks the process environment, so
//! one carrying authentication keys would override a profile's login: those paths
//! are neither copied in nor folded back.

use std::io;
use std::path::{Path, PathBuf};

use crate::model::lock::{Lock, Policy};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::accounts::fsx::{is_plain_object, serialise, write_atomic};

const SETTINGS_FILE: &str = "settings.json";
const BASE_FILE: &str = "settings.base.json";
pub(crate) const INJECT_PREFIX: &str = "session-settings-";
/// The stat stamp of the two settings files as the last sync left them; the fast check reads it.
const STAMP_FILE: &str = "settings.base.stamp";
/// How often a plan is remade when another session changed the files under it.
const MAX_ATTEMPTS: usize = 3;

/// The arguments of a launch without the settings file zclaude wrote for an earlier session. Such a
/// file names that session's profile to the router, and Claude Code repeats it in the command it
/// suggests for resuming: pasted under another account, every request carried the wrong name (mini,
/// 22 Dec 2026: a session on the default login filed its usage under gramini). The launch adds its own.
#[must_use]
pub fn without_injected_settings(args: &[String]) -> Vec<String> {
    let injected = |path: &str| {
        Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(INJECT_PREFIX))
    };
    let mut out = Vec::with_capacity(args.len());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            out.push(arg.clone());
            out.extend(rest.cloned());
            break;
        }
        if arg == "--settings" {
            match rest.next() {
                Some(path) if injected(path) => {}
                Some(path) => out.extend([arg.clone(), path.clone()]),
                None => out.push(arg.clone()),
            }
        } else if !arg.strip_prefix("--settings=").is_some_and(injected) {
            out.push(arg.clone());
        }
    }
    out
}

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

/// The settings paths a provider never takes from, or gives back to, the default file.
#[must_use]
pub fn private_paths(zai: bool) -> Vec<Vec<&'static str>> {
    let keys: Vec<&'static str> = if zai {
        AUTH_ENV_KEYS
            .iter()
            .chain(MODEL_ENV_KEYS.iter())
            .copied()
            .collect()
    } else {
        AUTH_ENV_KEYS.to_vec()
    };
    let mut paths: Vec<Vec<&'static str>> = keys.iter().map(|key| vec!["env", key]).collect();
    if zai {
        paths.push(vec!["model"]);
    }
    paths
}

fn is_private(path: &[String], privates: &[Vec<&'static str>]) -> bool {
    privates.iter().any(|hidden| {
        hidden.len() <= path.len()
            && hidden
                .iter()
                .zip(path)
                .all(|(hidden, key)| *hidden == key.as_str())
    })
}

/// The default settings with a profile's private paths removed.
#[must_use]
pub fn filter_settings(settings: &Value, zai: bool) -> (Value, Vec<String>) {
    let mut out = if is_plain_object(settings) {
        settings.clone()
    } else {
        Value::Object(Map::new())
    };
    let mut removed = Vec::new();
    for path in private_paths(zai) {
        let key = path.last().copied().unwrap_or_default();
        let parent = if path.len() == 1 {
            Some(&mut out)
        } else {
            out.get_mut(path.first().copied().unwrap_or_default())
        };
        let Some(parent) = parent
            .and_then(Value::as_object_mut)
            .filter(|p| p.contains_key(key))
        else {
            continue;
        };
        let _ = parent.shift_remove(key);
        removed.push(path.join("."));
    }
    if out
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty)
        && let Some(object) = out.as_object_mut()
    {
        let _ = object.shift_remove("env");
    }
    (out, removed)
}

/// One change between a base and the file that replaced it.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: Vec<String>,
    pub value: Option<Value>,
}

/// Every leaf where `next` differs from `base`. Objects are walked; anything
/// else, arrays included, is compared whole: a permissions list edited in a
/// profile is one decision rather than a set of positions.
#[must_use]
pub fn diff_settings(base: &Value, next: &Value, path: &[String]) -> Vec<Change> {
    if let (Some(left), Some(right)) = (base.as_object(), next.as_object()) {
        let mut keys: Vec<&String> = left.keys().collect();
        for key in right.keys() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        return keys
            .iter()
            .flat_map(|key| {
                let mut at = path.to_vec();
                at.push((*key).clone());
                match (right.get(key.as_str()), left.get(key.as_str())) {
                    (None, _) => vec![Change {
                        path: at,
                        value: None,
                    }],
                    (Some(value), None) => vec![Change {
                        path: at,
                        value: Some(value.clone()),
                    }],
                    (Some(value), Some(before)) => diff_settings(before, value, &at),
                }
            })
            .collect();
    }
    if base == next {
        Vec::new()
    } else {
        vec![Change {
            path: path.to_vec(),
            value: Some(next.clone()),
        }]
    }
}

/// `target` with each change applied, creating objects on the way down.
#[must_use]
pub fn apply_settings_changes(target: &Value, changes: &[Change]) -> Value {
    let mut out = if is_plain_object(target) {
        target.clone()
    } else {
        Value::Object(Map::new())
    };
    for change in changes {
        set_path(&mut out, &change.path, change.value.as_ref());
    }
    out
}

/// One change applied at `path`, creating objects on the way down.
fn set_path(node: &mut Value, path: &[String], value: Option<&Value>) {
    let Some(key) = path.first() else {
        return;
    };
    if path.len() == 1 {
        if let Some(object) = node.as_object_mut() {
            match value {
                None => {
                    let _ = object.shift_remove(key);
                }
                Some(value) => {
                    let _ = object.insert(key.clone(), value.clone());
                }
            }
        }
        return;
    }
    let is_object = node.get(key).is_some_and(is_plain_object);
    if !is_object && let Some(object) = node.as_object_mut() {
        let _ = object.insert(key.clone(), json!({}));
    }
    if let Some(next) = node.get_mut(key) {
        set_path(next, path.get(1..).unwrap_or_default(), value);
    }
}

/// The three files a sync works on, and the directory the stamp lives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The global `settings.json`, the one home of the user's settings.
    pub global: PathBuf,
    /// The profile's managed copy.
    pub home: PathBuf,
    /// What was pushed last time, so a difference in the copy is something Claude Code wrote there.
    pub base: PathBuf,
    /// The stat stamp of `global` and `home` after the last sync (the fast check).
    pub stamp: PathBuf,
}

impl Paths {
    /// `profile_root_dir` is the profile's own directory (the config directory's parent).
    #[must_use]
    pub fn new(global_dir: &str, profile_root_dir: &str, config_dir: &str) -> Self {
        Self {
            global: Path::new(global_dir).join(SETTINGS_FILE),
            home: Path::new(config_dir).join(SETTINGS_FILE),
            base: Path::new(profile_root_dir).join(BASE_FILE),
            stamp: Path::new(profile_root_dir).join(STAMP_FILE),
        }
    }
}

/// `(mtime_ns, size, inode)` of a file, or `None` when it does not exist.
fn stat_of(path: &Path) -> Option<(u128, u64, u64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())?
        .as_nanos();
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt as _;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0;
    Some((mtime, meta.len(), ino))
}

fn stamp_line(path: &Path) -> String {
    match stat_of(path) {
        Some((mtime, size, ino)) => format!("{mtime} {size} {ino}"),
        None => "-".to_owned(),
    }
}

/// The stamp as it stands: the global file's line, then the copy's.
#[must_use]
pub fn stamp(paths: &Paths) -> String {
    format!(
        "{}\n{}\n",
        stamp_line(&paths.global),
        stamp_line(&paths.home)
    )
}

/// The fast check: both files carry the mtime, size and inode the last sync
/// recorded. Two `stat`s and one small read; no JSON is parsed.
#[must_use]
pub fn settings_current(paths: &Paths) -> bool {
    std::fs::read_to_string(&paths.stamp).is_ok_and(|recorded| recorded == stamp(paths))
}

/// One step of bringing the copy in line with the global file.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsAction {
    /// A hand-made link sits where the copy belongs: removed, the copy replaces it.
    ReplaceLink,
    /// Changes made inside the profile since the last sync, folded back into the global file.
    FoldBack(Vec<Change>),
    /// The copy, refreshed from the global file with the profile's private paths left out.
    Push(String),
    /// What was pushed, remembered: the base file, and the stamp the fast check reads.
    Record { base: String, stamp: String },
    /// The global file does not parse: the profile keeps its last copy until it does.
    Keep(String),
}

/// What a sync would do, computed from the files as they stand.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsPlan {
    pub paths: Paths,
    pub actions: Vec<SettingsAction>,
    /// The private paths that were folded back (`env.permissions` style).
    pub folded: Vec<String>,
    pub error: Option<String>,
    /// What the plan was computed against: apply refuses when any of them moved on. The
    /// profile's own copy counts too: a change Claude Code writes there between the plan
    /// and the apply would otherwise be overwritten by a push built from the older copy.
    global_text: Option<String>,
    base_text: Option<String>,
    home_text: Option<String>,
}

enum Read {
    Missing,
    Unparseable,
    Json(Value),
}

fn read_json_state(path: &Path) -> Read {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Read::Missing;
    };
    match serde_json::from_str(&text) {
        Ok(value) => Read::Json(value),
        Err(_) => Read::Unparseable,
    }
}

/// Plan the sync. Never writes. `zai` says the provider whose private paths stay
/// out of both directions.
pub fn plan_settings(paths: &Paths, zai: bool) -> io::Result<SettingsPlan> {
    let mut plan = SettingsPlan {
        paths: paths.clone(),
        actions: Vec::new(),
        folded: Vec::new(),
        error: None,
        global_text: std::fs::read_to_string(&paths.global).ok(),
        base_text: std::fs::read_to_string(&paths.base).ok(),
        home_text: std::fs::read_to_string(&paths.home).ok(),
    };
    let source = match read_json_state(&paths.global) {
        Read::Json(value) => value,
        Read::Missing => json!({}),
        Read::Unparseable => {
            // Folding into, or copying from, a file that does not parse would lose
            // whatever the person is halfway through writing.
            let error = format!(
                "{} is not valid JSON; the profile keeps its last copy until it is.",
                paths.global.display()
            );
            plan.error = Some(error.clone());
            plan.actions.push(SettingsAction::Keep(error));
            return Ok(plan);
        }
    };
    let privates = private_paths(zai);
    let linked =
        std::fs::symlink_metadata(&paths.home).is_ok_and(|meta| meta.file_type().is_symlink());
    let home = if linked {
        Read::Missing
    } else {
        read_json_state(&paths.home)
    };
    let base = read_json_state(&paths.base);
    let base_text = std::fs::read_to_string(&paths.base).ok();

    let mut source = source;
    if let (Read::Json(home), Read::Json(base)) = (&home, &base)
        && is_plain_object(home)
        && is_plain_object(base)
    {
        let changes: Vec<Change> = diff_settings(base, home, &[])
            .into_iter()
            .filter(|change| !is_private(&change.path, &privates))
            .collect();
        if !changes.is_empty() {
            source = apply_settings_changes(&source, &changes);
            plan.folded = changes.iter().map(|c| c.path.join(".")).collect();
            plan.actions.push(SettingsAction::FoldBack(changes));
        }
    }
    if linked {
        // A link here is someone's hand-made share; the managed copy replaces it.
        plan.actions.push(SettingsAction::ReplaceLink);
    }
    let next = serialise(&filter_settings(&source, zai).0);
    let current = if linked {
        None
    } else {
        std::fs::read_to_string(&paths.home).ok()
    };
    if current.as_deref() != Some(next.as_str()) {
        plan.actions.push(SettingsAction::Push(next.clone()));
    }
    if base_text.as_deref() != Some(next.as_str())
        || std::fs::read_to_string(&paths.stamp).ok().as_deref() != Some(stamp(paths).as_str())
    {
        plan.actions.push(SettingsAction::Record {
            base: next,
            stamp: stamp(paths),
        });
    }
    Ok(plan)
}

/// What a sync did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SettingsDone {
    /// The private paths folded back into the global file.
    pub folded: Vec<String>,
    pub pushed: bool,
    pub relinked: bool,
    pub error: Option<String>,
}

/// What applying found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    Done(SettingsDone),
    /// The global file or the base changed under the plan: plan again.
    Stale,
}

/// Apply a plan under the credentials lock, and only if the files it was computed
/// against are the files still there. Two sessions on two profiles changing
/// settings at once each get the lock in turn, and the second one's plan, made
/// against what the first has already written, folds its change over it.
pub fn apply_settings(plan: &SettingsPlan, lock_dir: &Path) -> io::Result<Applied> {
    let lock = Lock::acquire(lock_dir, Policy::CREDENTIALS).map_err(io::Error::other)?;
    let result = apply_locked(plan);
    drop(lock);
    result
}

fn apply_locked(plan: &SettingsPlan) -> io::Result<Applied> {
    let paths = &plan.paths;
    let global_now = std::fs::read_to_string(&paths.global).ok();
    let base_now = std::fs::read_to_string(&paths.base).ok();
    let home_now = std::fs::read_to_string(&paths.home).ok();
    if global_now != plan.global_text || base_now != plan.base_text || home_now != plan.home_text {
        return Ok(Applied::Stale);
    }
    let mut done = SettingsDone {
        folded: plan.folded.clone(),
        ..SettingsDone::default()
    };
    for action in &plan.actions {
        match action {
            SettingsAction::Keep(error) => done.error = Some(error.clone()),
            SettingsAction::ReplaceLink => {
                std::fs::remove_file(&paths.home)?;
                done.relinked = true;
            }
            SettingsAction::FoldBack(changes) => {
                let source = match read_json_state(&paths.global) {
                    Read::Json(value) => value,
                    Read::Missing => json!({}),
                    Read::Unparseable => return Ok(Applied::Stale),
                };
                let next = apply_settings_changes(&source, changes);
                write_atomic(&paths.global, &serialise(&next), 0o644)?;
            }
            SettingsAction::Push(text) => {
                write_atomic(&paths.home, text, 0o600)?;
                done.pushed = true;
            }
            SettingsAction::Record { base, .. } => {
                write_atomic(&paths.base, base, 0o600)?;
                // The stamp of the files as this sync left them, not as it found them.
                write_atomic(&paths.stamp, &stamp(paths), 0o600)?;
            }
        }
    }
    Ok(Applied::Done(done))
}

/// Bring a profile's copy in line with the global file: the fast check first,
/// then plan and apply under the lock, planning again if another session got
/// there first.
pub fn sync_settings(paths: &Paths, zai: bool, lock_dir: &Path) -> io::Result<SettingsDone> {
    if settings_current(paths) {
        return Ok(SettingsDone::default());
    }
    for _ in 0..MAX_ATTEMPTS {
        let plan = plan_settings(paths, zai)?;
        match apply_settings(&plan, lock_dir)? {
            Applied::Done(done) => return Ok(done),
            Applied::Stale => {}
        }
    }
    Err(io::Error::other(
        "the settings changed under every attempt to sync them",
    ))
}

/// The `--settings` file for values that must outrank every settings file of the
/// session, the project's included: the router's endpoint and token. Named by
/// its content, so two launches with two routers never share one file; older
/// ones are removed. Answers the path, or `None` when there is nothing to inject.
pub fn write_inject_settings(
    profile_root_dir: &str,
    inject: Option<&Map<String, Value>>,
    now_ms: i64,
) -> io::Result<Option<PathBuf>> {
    let Some(inject) = inject.filter(|i| !i.is_empty()) else {
        return Ok(None);
    };
    let text = serialise(&json!({ "env": inject }));
    let name = format!(
        "{INJECT_PREFIX}{}.json",
        crate::model::paths::hex(Sha256::digest(text.as_bytes()).get(..6).unwrap_or_default())
    );
    let path = Path::new(profile_root_dir).join(&name);
    // Old files are litter, not state: a session reads this file when it starts,
    // and its own environment carries the same values. The week keeps the directory small.
    #[allow(clippy::cast_sign_loss)]
    let keep_after = u128::try_from(now_ms - 7 * 24 * 60 * 60 * 1000).unwrap_or(0);
    for entry in std::fs::read_dir(profile_root_dir)?.filter_map(Result::ok) {
        let entry_name = entry.file_name().to_string_lossy().into_owned();
        if entry_name == name || !entry_name.starts_with(INJECT_PREFIX) {
            continue;
        }
        let old = entry.path();
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(u128::MAX, |d| d.as_millis());
        if modified < keep_after {
            let _ = std::fs::remove_file(old);
        }
    }
    write_atomic(&path, &text, 0o600)?;
    Ok(Some(path))
}
