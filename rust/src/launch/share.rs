//! FOLD: duplicate of `accounts::share`, deleted at the fold
//!
//! What a profile borrows from the default Claude Code setup, by symlink
//! (profiles/share.js). Directories of inputs and of session state are linked
//! into the profile so every account reads and writes one copy. A profile made
//! before an item was shared may hold a real directory for it: that is adopted,
//! its entries move into the shared copy, anything that would overwrite a
//! different file is set aside, and the link takes its place. Nothing is
//! deleted that was not already present, byte for byte, in the shared copy.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// Directories that are inputs to Claude Code rather than state one account owns.
const SHARED_DIRS: [&str; 9] = [
    "agents",
    "commands",
    "skills",
    "rules",
    "output-styles",
    "workflows",
    "themes",
    "plugins",
    "ide",
];
const SHARED_FILES: [&str; 1] = ["CLAUDE.md"];

/// What a transcript refers to by session id or hash; shared only when asked.
const HISTORY_DIRS: [&str; 7] = [
    "projects",
    "file-history",
    "paste-cache",
    "plans",
    "tasks",
    "todos",
    "session-env",
];
const HISTORY_FILES: [&str; 1] = ["history.jsonl"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    pub config: bool,
    pub history: bool,
}

/// Items in the order a profile wants them, for the sharing it was configured with.
fn shared_items(share: Share) -> Vec<&'static str> {
    let mut items = Vec::new();
    if share.config {
        items.extend(SHARED_DIRS.iter().chain(&SHARED_FILES));
    }
    if share.history {
        items.extend(HISTORY_DIRS.iter().chain(&HISTORY_FILES));
    }
    items
}

fn is_directory_item(item: &str) -> bool {
    SHARED_DIRS.contains(&item) || HISTORY_DIRS.contains(&item)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LinkReport {
    pub linked_items: Vec<String>,
    pub absent: Vec<String>,
    pub occupied: Vec<String>,
    pub adopted: Vec<String>,
    pub kept: Vec<String>,
}

/// What became of a real copy the profile held where a link is wanted.
enum Adopted {
    /// Not something that can be folded into the shared copy.
    Not,
    Merged,
    /// Merged, but what differed from the shared copy was set aside here.
    KeptAside(String),
}

enum Outcome {
    Absent,
    Occupied,
    Linked,
    Adopted,
    Kept(String),
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(left), Ok(right)) if left == right)
}

/// Move every entry of `from` into `into`, recursing where both hold a
/// directory of the same name. Returns the entries left behind in `from`
/// because the shared copy already had a different file under that name.
fn merge_into(from: &Path, into: &Path) -> io::Result<Vec<String>> {
    fs::create_dir_all(into)?;
    let mut left = Vec::new();
    let mut names: Vec<_> = fs::read_dir(from)?
        .filter_map(Result::ok)
        .map(|e| e.file_name())
        .collect();
    names.sort();
    for name in names {
        let (source, target) = (from.join(&name), into.join(&name));
        let label = name.to_string_lossy().into_owned();
        let Ok(theirs) = fs::symlink_metadata(&target) else {
            fs::rename(&source, &target)?;
            continue;
        };
        let ours = fs::symlink_metadata(&source)?;
        if ours.is_dir() && theirs.is_dir() {
            let nested = merge_into(&source, &target)?;
            if nested.is_empty() {
                fs::remove_dir(&source)?;
            } else {
                left.extend(nested.into_iter().map(|entry| format!("{label}/{entry}")));
            }
        } else if ours.is_file() && theirs.is_file() && same_bytes(&source, &target) {
            fs::remove_file(&source)?;
        } else {
            left.push(label);
        }
    }
    Ok(left)
}

/// Lines of `from` that `into` lacks, appended in their order; then `from` goes.
fn merge_lines(from: &Path, into: &Path) -> io::Result<()> {
    let ours = fs::read_to_string(from)?;
    let theirs = fs::read_to_string(into).unwrap_or_default();
    let known: Vec<&str> = theirs.split('\n').collect();
    let missing: Vec<&str> = ours
        .split('\n')
        .filter(|l| !l.is_empty() && !known.contains(l))
        .collect();
    if !missing.is_empty() {
        let separator = if !theirs.is_empty() && !theirs.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(into)?;
        writeln!(file, "{separator}{}", missing.join("\n"))?;
    }
    fs::remove_file(from)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// Fold a profile's own copy of a shared item into the shared one, so a link
/// can replace it. `None` when the item is not something that can be adopted;
/// `Some(kept)` is where anything that could not be merged went.
fn adopt(item: &str, source: &Path, target: &Path) -> io::Result<Adopted> {
    let meta = fs::symlink_metadata(target)?;
    if HISTORY_FILES.contains(&item) && meta.is_file() {
        merge_lines(target, source)?;
        return Ok(Adopted::Merged);
    }
    if !is_directory_item(item) || !meta.is_dir() {
        return Ok(Adopted::Not);
    }
    let left = merge_into(target, source)?;
    if left.is_empty() {
        fs::remove_dir(target)?;
        return Ok(Adopted::Merged);
    }
    let mut kept = target.as_os_str().to_owned();
    kept.push(format!(".unmerged-{}", now_ms()));
    let kept = PathBuf::from(kept);
    fs::rename(target, &kept)?;
    tracing::warn!(item, kept = %kept.display(), ?left, "shared item adopted with conflicts kept aside");
    Ok(Adopted::KeptAside(kept.to_string_lossy().into_owned()))
}

fn link_one(item: &str, source: &Path, target: &Path) -> io::Result<Outcome> {
    if !exists(source) {
        // A directory nobody has written yet is created, so the profile links to
        // it from the start instead of growing a copy of its own to adopt later.
        if !is_directory_item(item) {
            return Ok(Outcome::Absent);
        }
        fs::create_dir_all(source)?;
    }
    let current = fs::symlink_metadata(target).ok();
    let mut kept = None;
    if let Some(meta) = &current {
        if meta.is_symlink() {
            if fs::read_link(target).ok().as_deref() == Some(source) {
                return Ok(Outcome::Linked);
            }
            fs::remove_file(target)?;
        } else {
            match adopt(item, source, target)? {
                Adopted::Not => return Ok(Outcome::Occupied),
                Adopted::Merged => {}
                Adopted::KeptAside(path) => kept = Some(path),
            }
        }
    }
    std::os::unix::fs::symlink(source, target)?;
    Ok(match (kept, current.is_some()) {
        (Some(path), _) => Outcome::Kept(path),
        (None, true) => Outcome::Adopted,
        (None, false) => Outcome::Linked,
    })
}

/// Point a profile at the shared items it was configured for.
pub fn link_shares(default_dir: &Path, config_dir: &Path, share: Share) -> io::Result<LinkReport> {
    fs::create_dir_all(config_dir)?;
    let mut result = LinkReport::default();
    for item in shared_items(share) {
        let label = item.to_owned();
        match link_one(item, &default_dir.join(item), &config_dir.join(item))? {
            Outcome::Absent => result.absent.push(label),
            Outcome::Occupied => result.occupied.push(label),
            Outcome::Linked => result.linked_items.push(label),
            Outcome::Adopted => {
                result.linked_items.push(label.clone());
                result.adopted.push(label);
            }
            Outcome::Kept(path) => {
                result.linked_items.push(label);
                result.kept.push(path);
            }
        }
    }
    Ok(result)
}

/// Shares that are no longer links, which is how an atomic write ends sharing without any error.
#[must_use]
pub fn detached_shares(config_dir: &Path, share: Share) -> Vec<String> {
    shared_items(share)
        .into_iter()
        .filter(|item| fs::symlink_metadata(config_dir.join(item)).is_ok_and(|m| !m.is_symlink()))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both() -> Share {
        Share {
            config: true,
            history: true,
        }
    }

    #[test]
    fn creates_the_shared_directories_and_links_them() {
        let dir = tempfile::tempdir().unwrap();
        let (default, profile) = (dir.path().join("default"), dir.path().join("profile"));
        let result = link_shares(&default, &profile, both()).unwrap();
        assert!(
            result.linked_items.contains(&"skills".to_owned())
                && result.linked_items.contains(&"projects".to_owned())
        );
        assert!(
            result.absent.contains(&"CLAUDE.md".to_owned()),
            "a missing file is not invented"
        );
        assert_eq!(
            fs::read_link(profile.join("skills")).unwrap(),
            default.join("skills")
        );
        assert_eq!(detached_shares(&profile, both()), Vec::<String>::new());
        assert_eq!(
            link_shares(&default, &profile, both()).unwrap().adopted,
            Vec::<String>::new(),
            "a second run changes nothing"
        );
    }

    #[test]
    fn adopts_a_real_directory_merging_equal_files_and_setting_aside_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let (default, profile) = (dir.path().join("default"), dir.path().join("profile"));
        fs::create_dir_all(default.join("skills/a")).unwrap();
        fs::create_dir_all(profile.join("skills/a")).unwrap();
        fs::write(default.join("skills/same"), "x").unwrap();
        fs::write(profile.join("skills/same"), "x").unwrap();
        fs::write(default.join("skills/a/f"), "theirs").unwrap();
        fs::write(profile.join("skills/a/f"), "mine").unwrap();
        fs::write(profile.join("skills/new"), "n").unwrap();
        let result = link_shares(
            &default,
            &profile,
            Share {
                config: true,
                history: false,
            },
        )
        .unwrap();
        assert_eq!(fs::read_to_string(default.join("skills/new")).unwrap(), "n");
        assert_eq!(
            fs::read_to_string(default.join("skills/a/f")).unwrap(),
            "theirs",
            "nothing is overwritten"
        );
        let kept = result
            .kept
            .first()
            .expect("the conflicting copy is kept aside");
        assert_eq!(
            fs::read_to_string(Path::new(kept).join("a/f")).unwrap(),
            "mine"
        );
        assert!(
            fs::symlink_metadata(profile.join("skills"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn merges_history_lines_and_reports_a_detached_share() {
        let dir = tempfile::tempdir().unwrap();
        let (default, profile) = (dir.path().join("default"), dir.path().join("profile"));
        fs::create_dir_all(&default).unwrap();
        fs::create_dir_all(&profile).unwrap();
        fs::write(default.join("history.jsonl"), "a\nb").unwrap();
        fs::write(profile.join("history.jsonl"), "b\nc\n").unwrap();
        let history = Share {
            config: false,
            history: true,
        };
        link_shares(&default, &profile, history).unwrap();
        assert_eq!(
            fs::read_to_string(default.join("history.jsonl")).unwrap(),
            "a\nb\nc\n"
        );
        fs::remove_file(profile.join("projects")).unwrap();
        fs::create_dir(profile.join("projects")).unwrap();
        assert_eq!(detached_shares(&profile, history), ["projects"]);
    }

    #[test]
    fn an_occupied_item_that_cannot_be_adopted_is_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (default, profile) = (dir.path().join("default"), dir.path().join("profile"));
        fs::create_dir_all(&default).unwrap();
        fs::create_dir_all(&profile).unwrap();
        fs::write(default.join("CLAUDE.md"), "x").unwrap();
        fs::write(profile.join("CLAUDE.md"), "mine").unwrap();
        let result = link_shares(
            &default,
            &profile,
            Share {
                config: true,
                history: false,
            },
        )
        .unwrap();
        assert_eq!(result.occupied, ["CLAUDE.md"]);
        assert_eq!(
            fs::read_to_string(profile.join("CLAUDE.md")).unwrap(),
            "mine"
        );
    }
}
