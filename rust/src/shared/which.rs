//! Which files of `~/.claude` the machines of a fleet share.
//!
//! `settings.json` goes by its keys, each a file of its own here (`settings.json#hooks`). Beside it:
//! `CLAUDE.md`, every file in the folders of [`TREES`], and each project's memory
//! (`projects/<folder>/memory/`). All else stays where it is: transcripts and history, caches,
//! `settings.local.json`, what hooks remember of this machine's sessions, and the copies that
//! [`super::beside`] leaves.

/// Folders whose every file is shared.
pub const TREES: [&str; 8] = [
    "agents",
    "commands",
    "rules",
    "output-styles",
    "workflows",
    "themes",
    "hooks",
    "skills",
];

/// Folders in them that belong to one machine.
const OF_ONE_MACHINE: [&str; 2] = ["skills/synced", "hooks/state"];
const NEVER: [&str; 3] = [".DS_Store", ".trash", "__pycache__"];

pub const SETTINGS: &str = "settings.json";
/// The index of a project's memory: a line for each.
const INDEX: &str = "MEMORY.md";
/// In the name of a version that lost against another one.
pub const BESIDE: &str = ".conflict-";
/// The home directory, as every machine reads it.
pub const HOME: &str = "${HOME}";

/// The key of `settings.json` that `name` stands for.
#[must_use]
pub fn setting(name: &str) -> Option<&str> {
    let key = name.strip_prefix(SETTINGS)?.strip_prefix('#')?;
    Some(key).filter(|key| !key.is_empty())
}

#[must_use]
pub fn is_index(name: &str) -> bool {
    name.rsplit('/').next() == Some(INDEX)
}

/// Whether two versions of it can be put together, for which the one before both is kept.
#[must_use]
pub fn is_put_together(name: &str) -> bool {
    setting(name).is_some() || is_index(name)
}

/// The desktop app's folders for a single chat.
fn is_scratch(project: &str) -> bool {
    project.contains("-Library-Application-Support-Claude-scratch-workspaces-")
        && (project.starts_with("-Users-") || project.starts_with(HOME))
}

/// Whether a file in one of the shared folders stays on this machine.
fn stays(name: &str) -> bool {
    let is_kept = |part: &str| NEVER.contains(&part) || part.contains(BESIDE);
    let is_in = |folder: &str| {
        let below = name.strip_prefix(folder);
        below.is_some_and(|below| below.is_empty() || below.starts_with('/'))
    };
    name.split('/').any(is_kept) || OF_ONE_MACHINE.into_iter().any(is_in)
}

/// Whether `name`, a path below `~/.claude`, is a shared file.
#[must_use]
pub fn is_shared(name: &str) -> bool {
    if setting(name).is_some() {
        return true;
    }
    match name.split('/').collect::<Vec<_>>().as_slice() {
        ["CLAUDE.md"] => true,
        ["projects", project, "memory", _, ..] => {
            !project.is_empty() && !is_scratch(project) && !stays(name)
        }
        [tree, _, ..] => TREES.contains(tree) && !stays(name),
        _ => false,
    }
}

/// Whether a change at `path`, below `~/.claude`, may be one of a shared file: it can be that of a
/// folder in which there are some.
#[must_use]
pub fn concerns(path: &str) -> bool {
    let is_whole = path.is_empty() || path == SETTINGS || is_shared(path);
    is_whole
        || match path.split('/').collect::<Vec<_>>().as_slice() {
            ["projects"] => true,
            ["projects", project] | ["projects", project, "memory"] => !is_scratch(project),
            [tree] => TREES.contains(tree),
            _ => false,
        }
}
