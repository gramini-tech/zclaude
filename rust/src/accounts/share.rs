//! What a profile borrows from the default Claude Code setup, by symlink.
//!
//! Settings and history are shared by every profile unless that profile turns
//! sharing off (owner, 20 Dec 2026): there is one global `~/.claude`, and a
//! profile's config directory links to the items it shares, so every account
//! reads and writes one copy of the plugins, skills, transcripts and prompt
//! history. `settings.json` is the one shared input that cannot be linked
//! (Claude Code replaces it with a temp file and a rename); `settings_sync.rs`
//! keeps a managed copy of it instead.
//!
//! Planning and applying are separate: the daemon plans on a file event and
//! applies what changed; the launcher runs [`links_current`], which answers from
//! `lstat` and `readlink` alone. Three things change a profile's links:
//!
//!   - repair: a profile that shares an item but holds a real copy of it (a
//!     detached link, after Claude Code replaced the link by a rename) has that
//!     copy folded into the shared one and the link restored, conflicts set
//!     aside next to it, as Node does;
//!   - privacy on: the links go, and the private items start there. Private
//!     settings begin as a copy of the global ones at that moment (hooks and
//!     permissions keep working); private history begins empty;
//!   - privacy off: the private items are moved aside, intact and unmerged, to
//!     `<profile root>/private-archive/<UTC timestamp>/`, and the links return.
//!     Nothing private is ever folded back or deleted silently.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Directories that are inputs to Claude Code rather than state one account owns.
pub const SHARED_DIRS: [&str; 9] = [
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

/// Single files worth sharing. Claude Code appends to these rather than replacing them.
pub const SHARED_FILES: [&str; 1] = ["CLAUDE.md"];

/// What a session needs to carry on under another account; shared only when asked.
pub const HISTORY_DIRS: [&str; 7] = [
    "projects",
    "file-history",
    "paste-cache",
    "plans",
    "tasks",
    "todos",
    "session-env",
];
pub const HISTORY_FILES: [&str; 1] = ["history.jsonl"];

/// Where a profile's private items wait after it goes back to sharing.
const ARCHIVE_DIR: &str = "private-archive";

/// Items in the order a profile wants them, for the sharing it was configured with.
#[must_use]
pub fn shared_items(share: (bool, bool)) -> Vec<&'static str> {
    let mut items = Vec::new();
    if share.0 {
        items.extend(SHARED_DIRS);
        items.extend(SHARED_FILES);
    }
    if share.1 {
        items.extend(HISTORY_DIRS);
        items.extend(HISTORY_FILES);
    }
    items
}

fn is_directory_item(item: &str) -> bool {
    SHARED_DIRS.contains(&item) || HISTORY_DIRS.contains(&item)
}

fn is_settings_item(item: &str) -> bool {
    SHARED_DIRS.contains(&item) || SHARED_FILES.contains(&item)
}

/// One step of bringing a profile's links in line with its sharing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// The profile has nothing there: make sure the shared item exists, then link.
    Link { item: &'static str },
    /// A link to somewhere else: point it at the shared item.
    Relink { item: &'static str },
    /// The profile holds a stray real copy of a shared item: fold it into the
    /// shared one, then link (repairing a detached link).
    Adopt { item: &'static str },
    /// A shared file the global setup does not have: nothing to link.
    Absent { item: &'static str },
    /// Something that cannot be folded in sits there: left alone.
    Occupied { item: &'static str },
}

/// What linking a profile's shared items takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlan {
    pub global_dir: PathBuf,
    pub profile_dir: PathBuf,
    /// Already a link to the shared item.
    pub current: Vec<&'static str>,
    pub actions: Vec<LinkAction>,
}

/// The fast check: is every shared item a link to the global one? `lstat` and
/// `readlink` only, no directory walk; no plan is needed when this answers yes.
#[must_use]
pub fn links_current(global_dir: &str, profile_dir: &str, share: (bool, bool)) -> bool {
    let from = Path::new(global_dir);
    let to = Path::new(profile_dir);
    shared_items(share).into_iter().all(|item| {
        is_link_to(&to.join(item), &from.join(item))
            || (!is_directory_item(item) && fs::symlink_metadata(from.join(item)).is_err())
    })
}

fn is_link_to(target: &Path, source: &Path) -> bool {
    fs::symlink_metadata(target).is_ok_and(|meta| meta.file_type().is_symlink())
        && fs::read_link(target).is_ok_and(|link| link == source)
}

/// Whether a real entry at `target` can be folded into the shared item.
fn adoptable(item: &str, target: &Path) -> bool {
    match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_file() => HISTORY_FILES.contains(&item),
        Ok(meta) => meta.is_dir() && is_directory_item(item),
        Err(_) => false,
    }
}

/// What would bring the profile's links in line with `share`. Never writes.
pub fn plan_links(
    global_dir: &str,
    profile_dir: &str,
    share: (bool, bool),
) -> io::Result<LinkPlan> {
    let mut plan = LinkPlan {
        global_dir: Path::new(global_dir).to_path_buf(),
        profile_dir: Path::new(profile_dir).to_path_buf(),
        current: Vec::new(),
        actions: Vec::new(),
    };
    for item in shared_items(share) {
        let source = plan.global_dir.join(item);
        let target = plan.profile_dir.join(item);
        let entry = fs::symlink_metadata(&target).ok();
        match entry.as_ref().filter(|meta| meta.file_type().is_symlink()) {
            Some(_) => {
                if fs::read_link(&target).is_ok_and(|link| link == source) {
                    plan.current.push(item);
                } else {
                    plan.actions.push(LinkAction::Relink { item });
                }
            }
            None if !crate::accounts::fsx::exists(&source) && !is_directory_item(item) => {
                // A shared file the global setup does not have yet (a CLAUDE.md nobody wrote).
                plan.actions.push(LinkAction::Absent { item });
            }
            None if entry.is_some() => {
                if adoptable(item, &target) {
                    plan.actions.push(LinkAction::Adopt { item });
                } else {
                    plan.actions.push(LinkAction::Occupied { item });
                }
            }
            None => plan.actions.push(LinkAction::Link { item }),
        }
    }
    Ok(plan)
}

/// What applying a plan did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Applied {
    /// Every item that is now a link (the ones that already were included).
    pub linked: Vec<String>,
    pub absent: Vec<String>,
    pub occupied: Vec<String>,
    pub adopted: Vec<String>,
    /// Paths of the copies set aside because they held files the shared copy lacks.
    pub kept: Vec<String>,
}

impl Applied {
    fn note(&mut self, item: &'static str) {
        self.linked.push(item.to_owned());
    }
}

/// Bring the links in line. `now_ms` names the copies set aside.
pub fn apply_links(plan: &LinkPlan, now_ms: i64) -> io::Result<Applied> {
    let mut done = Applied::default();
    for item in &plan.current {
        done.note(item);
    }
    for action in &plan.actions {
        match action {
            LinkAction::Absent { item } => done.absent.push((*item).to_owned()),
            LinkAction::Occupied { item } => done.occupied.push((*item).to_owned()),
            LinkAction::Link { item } => {
                ensure_source(item, &plan.global_dir)?;
                symlink_item(item, &plan.global_dir, &plan.profile_dir)?;
                done.note(item);
            }
            LinkAction::Relink { item } => {
                ensure_source(item, &plan.global_dir)?;
                fs::remove_file(plan.profile_dir.join(item))?;
                symlink_item(item, &plan.global_dir, &plan.profile_dir)?;
                done.note(item);
            }
            LinkAction::Adopt { item } => {
                ensure_source(item, &plan.global_dir)?;
                let kept = adopt(
                    item,
                    &plan.global_dir.join(item),
                    &plan.profile_dir.join(item),
                    now_ms,
                )?;
                if let Some(kept) = kept {
                    done.kept.push(kept.display().to_string());
                }
                symlink_item(item, &plan.global_dir, &plan.profile_dir)?;
                done.note(item);
                done.adopted.push((*item).to_owned());
            }
        }
    }
    Ok(done)
}

/// A directory nobody has written yet is created, so the profile links to it from
/// the start instead of growing a copy of its own to adopt later.
fn ensure_source(item: &str, global_dir: &Path) -> io::Result<()> {
    let source = global_dir.join(item);
    if !crate::accounts::fsx::exists(&source) && is_directory_item(item) {
        crate::accounts::fsx::mkdir_private(&source)?;
    }
    Ok(())
}

/// Link `item` in the profile to the shared copy. Two sessions starting together repair the same
/// profile at once (mbp, 21 Dec 22:28: eleven "File exists" warnings in a minute, every link
/// already right): a link that is already there and points at the shared copy is the result
/// wanted, not an error; anything else in its place still is one.
fn symlink_item(item: &str, global_dir: &Path, profile_dir: &Path) -> io::Result<()> {
    let (source, target) = (global_dir.join(item), profile_dir.join(item));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&source, &target);
    #[cfg(windows)]
    let made = if is_directory_item(item) {
        std::os::windows::fs::symlink_dir(&source, &target)
    } else {
        std::os::windows::fs::symlink_file(&source, &target)
    };
    match made {
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::read_link(&target).is_ok_and(|to| to == source) =>
        {
            Ok(())
        }
        other => other,
    }
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(left), Ok(right)) if left == right)
}

/// Move every entry of `from` into `into`, recursing where both hold a directory
/// of the same name. Returns the entries left behind in `from` because the
/// shared copy already had a different file under that name.
fn merge_into(from: &Path, into: &Path) -> io::Result<Vec<String>> {
    crate::accounts::fsx::mkdir_private(into)?;
    let mut left = Vec::new();
    let mut names: Vec<String> = fs::read_dir(from)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let source = from.join(&name);
        let target = into.join(&name);
        let Some(theirs) = fs::symlink_metadata(&target).ok() else {
            fs::rename(&source, &target)?;
            continue;
        };
        let ours = fs::symlink_metadata(&source)?;
        if ours.is_dir() && theirs.is_dir() {
            let nested = merge_into(&source, &target)?;
            if nested.is_empty() {
                fs::remove_dir(&source)?;
            } else {
                left.extend(nested.iter().map(|n| format!("{name}/{n}")));
            }
            continue;
        }
        if ours.is_file() && theirs.is_file() && same_bytes(&source, &target) {
            fs::remove_file(&source)?;
            continue;
        }
        left.push(name);
    }
    Ok(left)
}

fn append_private(path: &Path, text: &str) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

/// Lines of `from` that `into` lacks, appended in their order; then `from` goes.
fn merge_lines(from: &Path, into: &Path) -> io::Result<()> {
    let ours = fs::read_to_string(from)?;
    let theirs = fs::read_to_string(into).unwrap_or_default();
    let known: BTreeSet<&str> = theirs.split('\n').collect();
    let missing: Vec<&str> = ours
        .split('\n')
        .filter(|line| !line.is_empty() && !known.contains(line))
        .collect();
    if !missing.is_empty() {
        let separator = if !theirs.is_empty() && !theirs.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        append_private(into, &format!("{separator}{}\n", missing.join("\n")))?;
    }
    fs::remove_file(from)
}

/// Fold a stray copy of a shared item into the shared one. The path is what was
/// set aside, when some entries conflicted.
fn adopt(item: &str, source: &Path, target: &Path, now_ms: i64) -> io::Result<Option<PathBuf>> {
    let entry = fs::symlink_metadata(target)?;
    if HISTORY_FILES.contains(&item) && entry.is_file() {
        merge_lines(target, source)?;
        return Ok(None);
    }
    let left = merge_into(target, source)?;
    if left.is_empty() {
        fs::remove_dir(target)?;
        return Ok(None);
    }
    let kept = PathBuf::from(format!("{}.unmerged-{now_ms}", target.display()));
    fs::rename(target, &kept)?;
    tracing::warn!(
        target: "profile",
        "shared item adopted with conflicts kept aside; item = {item}, kept = {}",
        kept.display()
    );
    Ok(Some(kept))
}

/// How a private item starts when a profile turns privacy on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// A copy of the global item at that moment (settings).
    Copy,
    /// Empty (history).
    Empty,
}

/// What changing a profile's sharing takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangePlan {
    pub global_dir: PathBuf,
    pub profile_dir: PathBuf,
    /// Items that stop being shared and are links now: the private item starts as stated.
    pub privatise: Vec<(&'static str, Start)>,
    /// The directory the private items go to when sharing returns.
    pub archive_dir: PathBuf,
    /// Items that become shared and are real entries now: moved aside there, unmerged.
    pub archive: Vec<&'static str>,
    pub links: LinkPlan,
}

/// Plan a change of what a profile shares. `profile_root_dir` is the profile's
/// own directory (its config directory's parent), where the archive lives.
pub fn plan_change(
    global_dir: &str,
    profile_dir: &str,
    profile_root_dir: &str,
    from: (bool, bool),
    to: (bool, bool),
    now_ms: i64,
) -> io::Result<ChangePlan> {
    let before = shared_items(from);
    let after = shared_items(to);
    let global = Path::new(global_dir);
    let profile = Path::new(profile_dir);
    let privatise = before
        .iter()
        .filter(|item| !after.contains(item))
        .filter(|item| is_link_to(&profile.join(item), &global.join(item)))
        .map(|item| {
            (
                *item,
                if is_settings_item(item) {
                    Start::Copy
                } else {
                    Start::Empty
                },
            )
        })
        .collect();
    let archive: Vec<&'static str> = after
        .iter()
        .filter(|item| !before.contains(item))
        .filter(|item| {
            fs::symlink_metadata(profile.join(item))
                .is_ok_and(|meta| !meta.file_type().is_symlink())
        })
        .copied()
        .collect();
    // The private items leave before the links are planned, so each item's place is empty.
    let mut links = plan_links(global_dir, profile_dir, (to.0, to.1))?;
    links
        .actions
        .retain(|action| !matches!(action, LinkAction::Adopt { item } if archive.contains(item)));
    for item in &archive {
        links.actions.push(LinkAction::Link { item });
    }
    Ok(ChangePlan {
        global_dir: global.to_path_buf(),
        profile_dir: profile.to_path_buf(),
        privatise,
        archive_dir: Path::new(profile_root_dir)
            .join(ARCHIVE_DIR)
            .join(stamp(now_ms)),
        archive,
        links,
    })
}

#[allow(clippy::cast_precision_loss)]
/// A UTC timestamp a directory can be named by (`20261220T093000Z`).
#[must_use]
pub fn stamp(now_ms: i64) -> String {
    let iso = crate::model::time::iso_js(now_ms as f64);
    let digits: String = iso
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'T')
        .take(15)
        .collect();
    format!("{digits}Z")
}

/// What applying a share change did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChangeApplied {
    /// Items that became private, and how each started.
    pub made_private: Vec<(String, Start)>,
    /// Where the private items of a profile that shares again were put, and which.
    pub archived: Option<(String, Vec<String>)>,
    pub links: Applied,
}

/// Apply a share change. The private items are moved or copied first; the links
/// are restored last, so at every step the profile holds a usable item.
pub fn apply_change(plan: &ChangePlan, now_ms: i64) -> io::Result<ChangeApplied> {
    let mut done = ChangeApplied::default();
    for (item, start) in &plan.privatise {
        let source = plan.global_dir.join(item);
        let target = plan.profile_dir.join(item);
        let staged = PathBuf::from(format!("{}.private-{now_ms}", target.display()));
        match start {
            Start::Copy => copy_private(&source, &staged)?,
            Start::Empty => start_empty(item, &staged)?,
        }
        fs::remove_file(&target)?;
        if let Err(error) = fs::rename(&staged, &target) {
            let _ = fs::remove_dir_all(&staged);
            let _ = fs::remove_file(&staged);
            symlink_item(item, &plan.global_dir, &plan.profile_dir)?;
            return Err(error);
        }
        done.made_private.push(((*item).to_owned(), *start));
    }
    if !plan.archive.is_empty() {
        crate::accounts::fsx::mkdir_private(&plan.archive_dir)?;
        for item in &plan.archive {
            fs::rename(plan.profile_dir.join(item), plan.archive_dir.join(item))?;
        }
        done.archived = Some((
            plan.archive_dir.display().to_string(),
            plan.archive.iter().map(|item| (*item).to_owned()).collect(),
        ));
    }
    done.links = apply_links(&plan.links, now_ms)?;
    Ok(done)
}

/// A private history item starts empty: a new directory, or an empty file.
fn start_empty(item: &str, to: &Path) -> io::Result<()> {
    if is_directory_item(item) {
        crate::accounts::fsx::mkdir_private(to)
    } else {
        crate::accounts::fsx::write_atomic(to, "", 0o600)
    }
}

/// A private copy of a shared item: directories recursively, files with their
/// mode, links as links.
fn copy_private(source: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        let link = fs::read_link(source)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(link, to)?;
        return Ok(());
    }
    if meta.is_dir() {
        crate::accounts::fsx::mkdir_private(to)?;
        let mut names: Vec<String> = fs::read_dir(source)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            copy_private(&source.join(&name), &to.join(&name))?;
        }
        return Ok(());
    }
    fs::copy(source, to)?;
    crate::accounts::fsx::set_mode(to, crate::accounts::fsx::mode_or(source, 0o600))
}

/// Shares that are no longer links, which is how an atomic write ends sharing without any error.
#[must_use]
pub fn detached_shares(config_dir: &str, share: (bool, bool)) -> Vec<String> {
    let to = Path::new(config_dir);
    shared_items(share)
        .into_iter()
        .filter(|item| {
            fs::symlink_metadata(to.join(item)).is_ok_and(|meta| !meta.file_type().is_symlink())
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod race_tests {
    use super::symlink_item;

    /// A second repair racing the first finds the link made: done, not an error. Something else
    /// in its place is still refused.
    #[test]
    #[cfg(unix)]
    fn a_link_already_made_by_a_racing_repair_is_the_result_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let (global, profile) = (dir.path().join("g"), dir.path().join("p"));
        std::fs::create_dir_all(global.join("agents")).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        symlink_item("agents", &global, &profile).unwrap();
        symlink_item("agents", &global, &profile).unwrap();
        std::fs::write(profile.join("CLAUDE.md"), "mine").unwrap();
        assert!(symlink_item("CLAUDE.md", &global, &profile).is_err());
    }
}
