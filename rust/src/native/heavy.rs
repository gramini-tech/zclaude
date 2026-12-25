//! Commands that take a machine for themselves: builds of everything, whole test suites, and what
//! the project calls heavy (`heavy = ["make release"]` in `.cdeck/project.toml`). One runs at a time
//! on a machine, whichever team started it. The turn is a lock on a file, so that it ends with
//! whoever holds it.

use std::fs::{File, TryLockError};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::Path;

use super::boot::project;
use super::command::parts;
use super::opinion::checks::is_whole;
use super::opinion::words;

/// The file, in cdeck's folder.
pub const FILE: &str = "heavy.lock";

/// Whether `command` is one, in the project at `root`.
#[must_use]
pub fn is(root: &Path, command: &str) -> bool {
    let named = named(root);
    is_whole(command)
        || parts(command)
            .iter()
            .any(|part| builds_all(part) || named.iter().any(|one| begins(part, one)))
}

/// The commands that the project calls heavy.
fn named(root: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(root.join(".cdeck").join(project::FILE));
    let all = project::table(&text.unwrap_or_default(), None).unwrap_or_default();
    let mut all = all.into_iter().filter(|(name, _)| name == "heavy");
    all.next()
        .map_or_else(Vec::new, |(_, value)| project::words(&value))
}

/// Whether the words of `named` are the first of `part`.
fn begins(part: &str, named: &str) -> bool {
    let (part, named) = (words(part), words(named));
    !named.is_empty() && part.starts_with(&named)
}

fn builds_all(part: &str) -> bool {
    let all: Vec<String> = words(part)
        .iter()
        .map(|word| word.rsplit('/').next().unwrap_or(word).to_lowercase())
        .collect();
    let has = |word: &str| all.iter().any(|w| w == word);
    match all.first().map(String::as_str) {
        Some("cargo") => has("build") && (has("--release") || has("-r")),
        Some("docker" | "podman" | "flutter") => has("build"),
        Some("bitbake" | "xcodebuild") => true,
        _ => false,
    }
}

/// Wait until no other heavy command runs on this machine; `tell` says that it waits, and for whom.
/// The turn lasts as long as what is returned.
pub fn turn(at: &Path, whose: &str, tell: impl FnOnce(&str)) -> io::Result<File> {
    let mut lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(at)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let mut other = String::new();
            // Where a locked file cannot be read, it is only not said whose it is.
            let _ = lock.read_to_string(&mut other);
            tell(other.trim());
            lock.lock()?;
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    lock.set_len(0)?;
    lock.rewind()?;
    lock.write_all(whose.as_bytes())?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_whole_suites_and_what_the_project_names_are_heavy() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join(".cdeck");
        std::fs::create_dir_all(&at).unwrap();
        let set = "production = false\nheavy = [\"make release\", \"./gate.sh\"]\n[git]\nheavy = [\"ls\"]\n";
        std::fs::write(at.join("project.toml"), set).unwrap();
        for run in [
            "cargo build --release",
            "cd app && npm test",
            "make release",
            "make release VERSION=2 | tail",
            "./gate.sh --all",
            "podman build -t x .",
        ] {
            assert!(is(dir.path(), run), "{run}");
        }
        for run in [
            "make releases",
            "make",
            "ls",
            "echo make release",
            "cargo check",
        ] {
            assert!(!is(dir.path(), run), "{run}");
        }
    }

    #[test]
    fn one_waits_for_the_other_and_is_told_whose_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join(FILE);
        let first = turn(&at, "shop", |_| panic!("nobody runs one")).unwrap();
        let (say, hear) = std::sync::mpsc::channel();
        let (to, at_two) = (say.clone(), at.clone());
        let second = std::thread::spawn(move || {
            let _turn = turn(&at_two, "site", |other| to.send(other.to_owned()).unwrap()).unwrap();
            say.send("runs".into()).unwrap();
        });
        assert_eq!(
            hear.recv().unwrap(),
            if cfg!(windows) { "" } else { "shop" }
        );
        let early = hear.recv_timeout(std::time::Duration::from_millis(200));
        assert!(early.is_err(), "it did not wait");
        drop(first);
        assert_eq!(hear.recv().unwrap(), "runs");
        second.join().unwrap();
        assert_eq!(std::fs::read_to_string(&at).unwrap(), "site");
    }
}
