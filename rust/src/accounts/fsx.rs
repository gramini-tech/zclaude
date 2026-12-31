//! Filesystem pieces the profile writers share: private directories (0700), the
//! mode a file had, and a plain-object test.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

/// Create a directory and every missing parent, private to the user.
pub fn mkdir_private(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Make a link at `at` that leads to `target`. Windows refuses it to a person without the right.
///
/// # Errors
///
/// When the system refuses.
pub fn link(target: &Path, at: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(windows)]
    return if at.parent().unwrap_or(at).join(target).is_dir() {
        std::os::windows::fs::symlink_dir(target, at)
    } else {
        std::os::windows::fs::symlink_file(target, at)
    };
}

#[must_use]
pub fn is_link(at: &Path) -> bool {
    fs::symlink_metadata(at).is_ok_and(|is| is.file_type().is_symlink())
}

/// Make a link at `at` in place of what is there, which stays where the system refuses the link.
///
/// # Errors
///
/// When the system refuses.
pub fn link_over(target: &Path, at: &Path) -> io::Result<()> {
    if let Some(dir) = at.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = at.with_extension(format!("{}.link", std::process::id()));
    // One that a program left which ended in between.
    let _ = fs::remove_file(&new);
    link(target, &new)?;
    let done = fs::rename(&new, at);
    if done.is_err() {
        let _ = unlink(&new);
    }
    done
}

/// Windows knows a link to a folder from one to a file, and one that was made before its target was
/// there is for a file: once a folder stands there, make it anew. Whether it was.
///
/// # Errors
///
/// When the system refuses.
#[cfg_attr(not(windows), allow(clippy::unnecessary_wraps, unused_variables))]
pub fn mend_link(at: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt as _;
        let target = fs::read_link(at)?;
        let is_for_a_file = fs::symlink_metadata(at)?.file_type().is_symlink_file();
        if is_for_a_file && at.parent().unwrap_or(at).join(&target).is_dir() {
            let new = at.with_extension(format!("{}.mend", std::process::id()));
            link(&target, &new)?;
            unlink(at)?;
            return fs::rename(&new, at).map(|()| true);
        }
    }
    Ok(false)
}

/// Take away a file or a link; Windows takes a link to a folder for a folder.
///
/// # Errors
///
/// When the system refuses.
pub fn unlink(at: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt as _;
        if fs::symlink_metadata(at)?.file_type().is_symlink_dir() {
            return fs::remove_dir(at);
        }
    }
    fs::remove_file(at)
}

/// The mode a file has, or `fallback` when it does not exist.
#[must_use]
pub fn mode_or(#[cfg_attr(not(unix), allow(unused_variables))] path: &Path, fallback: u32) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(meta) = fs::symlink_metadata(path) {
            return meta.permissions().mode() & 0o777;
        }
    }
    fallback
}

/// Whether `path` exists (the link itself, not what it points at).
#[must_use]
pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// A JSON object that is not an array and not null.
#[must_use]
pub fn is_plain_object(value: &Value) -> bool {
    value.is_object()
}

/// Write a file through the atomic writer with the mode it had, else `fallback`.
pub fn write_atomic(path: &Path, text: &str, fallback: u32) -> io::Result<()> {
    crate::model::store::write_text_atomic(path, text, mode_or(path, fallback))
}

/// `JSON.stringify(value, null, 2)` with the newline every settings file ends in.
#[must_use]
pub fn serialise(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

/// Parsed JSON, `None` for a missing file, `Some(Err(()))` for one that does not parse.
#[must_use]
pub fn read_json(path: &Path) -> Option<Result<Value, ()>> {
    let text = fs::read_to_string(path).ok()?;
    Some(serde_json::from_str(&text).map_err(|_| ()))
}

/// Give a file a mode (no-op off Unix).
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_was_there_before_its_folder_opens_once_that_has_come() {
        let dir = tempfile::tempdir().unwrap();
        let (to, at) = (dir.path().join("skill"), dir.path().join("linked"));
        link(&to, &at).unwrap();
        assert!(!mend_link(&at).unwrap());
        fs::create_dir(&to).unwrap();
        fs::write(to.join("SKILL.md"), "it").unwrap();
        assert!(fs::read_dir(&at).is_err());
        assert!(mend_link(&at).unwrap());
        assert_eq!(fs::read_to_string(at.join("SKILL.md")).unwrap(), "it");
        assert!(!mend_link(&at).unwrap());
    }
}
