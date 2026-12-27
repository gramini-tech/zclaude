//! How a path is spelled. Windows gives a path that it made whole a mark in front (`\\?\`), which
//! neither a hook nor podman nor a rule about a folder knows, and parts it with `\`, which makes
//! the same file of a project another word than on every other machine. Both are put right here.

use std::io;
use std::path::{Path, PathBuf};

/// Where a path leads once every link on the way is followed.
///
/// # Errors
///
/// When there is nothing, or the system does not let it be read.
#[allow(clippy::disallowed_methods)]
pub fn real(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    path.as_ref().canonicalize().map(plain)
}

/// Where `path` leads once its links are followed, or as given when it does not exist.
#[must_use]
pub fn resolved(path: &Path) -> PathBuf {
    real(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Without the mark in front, where the path means the same without it: a drive's, not too long.
fn plain(path: PathBuf) -> PathBuf {
    const LONGEST: usize = 260;
    if !cfg!(windows) {
        return path;
    }
    let short = path.to_str().and_then(|text| text.strip_prefix(r"\\?\"));
    let is_drive = |text: &&str| text.as_bytes().get(1) == Some(&b':') && text.len() < LONGEST;
    short.filter(is_drive).map(PathBuf::from).unwrap_or(path)
}

/// A path in words, for a model, a file of a project or a person: parted by `/` on every system.
#[must_use]
pub fn worded(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// The longest name of a file that is made here.
pub const NAME: usize = 60;

/// A file's name from the first words of a text.
#[must_use]
pub fn slug(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut out: String = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join("-");
    out.truncate(NAME);
    if out.is_empty() {
        "note".to_owned()
    } else {
        out
    }
}

/// A whole path for a test that needs one and no file there: on Windows it begins with a drive.
#[cfg(test)]
#[must_use]
pub fn whole(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{path}").replace('/', "\\")
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_name_is_made_of_the_first_words() {
        assert_eq!(
            slug("Store needs the Emulator, always!"),
            "store-needs-the-emulator-always"
        );
        assert_eq!(slug("---"), "note");
    }

    #[test]
    fn a_path_made_whole_is_one_that_other_programs_know() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        let found = real(dir.path().join("a").join("..").join("a")).unwrap();
        assert!(found.is_absolute() && found.is_dir());
        assert!(!worded(&found).contains(['\\', '?']), "{found:?}");
        assert!(worded(&found).ends_with("/a"), "{found:?}");
        assert!(real(dir.path().join("b")).is_err());
    }
}
