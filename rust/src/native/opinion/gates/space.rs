//! One working copy of what a build leaves behind, and no build on a full disk:
//! `.cdeck/space.toml` (`min_free_gib`, `[[build]]` rows with a `path`).

use std::path::{Path, PathBuf};

use super::builds::named;
use super::disk::{free_gib, full_disk};
use super::line::Run;
use super::{Held, ask_git, settings};
use crate::native::boot::project;
use crate::native::gate::act::real;
use crate::native::tools::resolve;

/// How deep the project is searched for the folders that builds have made.
const DEPTH: usize = 3;
/// Programs whose words are only words.
const SAYS: [&str; 8] = ["git", "echo", "printf", "grep", "rg", "sed", "awk", "cat"];

/// What tells that a folder was made by a kind of build: every one of these is in it.
const EVIDENCE: [(&str, &[&str]); 5] = [
    ("cargo", &[".rustc_info.json"]),
    ("cmake", &["CMakeCache.txt"]),
    ("kbuild", &["include/config/auto.conf"]),
    ("gocache", &["00", "ff", "trim.txt"]),
    ("xcode", &["Build", "ModuleCache.noindex"]),
];
pub(super) fn held(root: &Path, runs: &[Run]) -> Option<Held> {
    held_with(root, runs, free_gib)
}

fn held_with(root: &Path, runs: &[Run], free: impl Fn(&Path) -> Option<f64>) -> Option<Held> {
    if runs.iter().any(|run| run.is_remote) {
        return None;
    }
    let settings = settings(root, "space.toml");
    let found = full_disk(root, &settings, runs, free);
    found.or_else(|| {
        let ran = runs.iter().filter(|run| !SAYS.contains(&run.program()));
        ran.flat_map(|run| named(run).into_iter().map(move |n| (run, n)))
            .filter(|(run, _)| !is_tracked(root, run))
            .find_map(|(run, (kind, folder))| another(root, &settings, &run.at, kind, &folder))
    })
}

/// A tracked script is a reviewed tool.
fn is_tracked(root: &Path, run: &Run) -> bool {
    run.script.as_ref().is_some_and(|path| {
        let path = path.to_string_lossy();
        ask_git(root, &["ls-files", "--error-unmatch", "--", &path]).is_some()
    })
}

/// 07.4: a folder that would be a second one of its kind.
fn another(root: &Path, settings: &str, at: &Path, kind: &str, folder: &str) -> Option<Held> {
    let path = spelled(at, folder)?;
    let root = real(root);
    let rows = project::rows(settings, "build").into_iter().flatten();
    let mut declared = rows.filter(|(key, _)| key == "path");
    if path.exists() || declared.any(|(_, v)| path.starts_with(root.join(project::text(&v)))) {
        return None;
    }
    let tmp = root.join("tmp");
    let have = build_folder(&root, kind, &tmp);
    if have.is_none() && !path.starts_with(&tmp) {
        return None;
    }
    let reuse = have.map_or_else(
        || "use the project's own folder, never one in tmp/".to_owned(),
        |have| {
            let have = have.strip_prefix(&root).unwrap_or(&have);
            format!("reuse {}", crate::model::spelling::worded(have))
        },
    );
    Some(Held::no(
        "07.4",
        format!(
            "{folder} would be another {kind} build folder: {reuse}. One that is needed beside it is declared as a [[build]] row in .cdeck/space.toml"
        ),
    ))
}

/// Where a folder as a command names it is; `None` when a variable in it cannot be known.
fn spelled(at: &Path, folder: &str) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let folder = folder
        .replace("$PWD", &at.to_string_lossy())
        .replace("$HOME", &home.to_string_lossy());
    (!folder.contains('$')).then(|| real(&resolve(at, &folder)))
}

/// A folder of the project's that such a build has written, outside `tmp`.
fn build_folder(root: &Path, kind: &str, tmp: &Path) -> Option<PathBuf> {
    let (_, marks) = EVIDENCE.iter().find(|(name, _)| *name == kind)?;
    let is_made = |path: &&PathBuf| marks.iter().all(|mark| path.join(mark).exists());
    let mut level = vec![root.to_owned()];
    for _ in 0..DEPTH {
        level = level
            .iter()
            .flat_map(|folder| folders_in(folder, tmp))
            .collect();
        if let Some(made) = level.iter().find(is_made) {
            return Some(made.clone());
        }
    }
    None
}

fn folders_in(folder: &Path, tmp: &Path) -> Vec<PathBuf> {
    let entries = folder.read_dir().into_iter().flatten().flatten();
    let folders = entries.filter(|entry| {
        let name = entry.file_name();
        name != ".git" && name != "node_modules" && entry.file_type().is_ok_and(|t| t.is_dir())
    });
    folders
        .map(|entry| entry.path())
        .filter(|path| path != tmp)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::line::read;
    use super::*;

    #[test]
    fn a_build_reuses_the_folder_and_needs_room() {
        let dir = tempfile::tempdir().unwrap();
        let root = &real(dir.path());
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::write(root.join("target/.rustc_info.json"), "{}").unwrap();
        std::fs::create_dir(root.join(".cdeck")).unwrap();
        let settings = "min_free_gib = 10\n[[build]]\npath = \"target-riscv\"\ngib = 5\n";
        std::fs::write(root.join(".cdeck/space.toml"), settings).unwrap();
        let lane = "export CARGO_TARGET_DIR=target-lane-c\ncargo build\n";
        std::fs::write(root.join("lane.sh"), lane).unwrap();
        for (command, expected, free) in [
            ("cargo build --release", None, 100.0),
            ("CARGO_TARGET_DIR=target cargo build", None, 100.0),
            (
                "CARGO_TARGET_DIR=target-lane-b cargo build",
                Some("07.4"),
                100.0,
            ),
            (
                "export CARGO_TARGET_DIR=$PWD/tmp/lane/target; cargo build",
                Some("07.4"),
                100.0,
            ),
            (
                "cargo build --target-dir /tmp/no-such-space-guard-folder",
                Some("07.4"),
                100.0,
            ),
            ("cargo build --target-dir=target-b", Some("07.4"), 100.0),
            ("CARGO_TARGET_DIR=target-riscv cargo build", None, 100.0),
            ("cmake -S . -B build", None, 100.0),
            ("cmake -S . -B tmp/b2", Some("07.4"), 100.0),
            ("GOCACHE=$PWD/tmp/gocache go build ./x", Some("07.4"), 100.0),
            ("make O=out defconfig", None, 100.0),
            (
                "git commit -m 'set CARGO_TARGET_DIR=target-x; no'",
                None,
                100.0,
            ),
            ("echo CARGO_TARGET_DIR=target-x", None, 100.0),
            (
                "ssh host 'CARGO_TARGET_DIR=/data/t2 cargo build'",
                None,
                100.0,
            ),
            ("cargo build", Some("07.25"), 3.0),
            ("bitbake core-image-minimal", Some("07.25"), 3.0),
            ("docker compose build", Some("07.25"), 3.0),
            ("npm run build", Some("07.25"), 3.0),
            ("cargo clean", None, 3.0),
            ("git status && ls", None, 3.0),
            ("bash lane.sh", Some("07.4"), 100.0),
            ("$env:CARGO_TARGET_DIR=t2 cargo build", Some("07.4"), 100.0),
        ] {
            let held = held_with(root, &read(root, command), |_| Some(free));
            assert_eq!(held.map(|h| h.rule), expected, "{command}");
        }
    }
}
