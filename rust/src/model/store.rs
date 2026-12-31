//! Files written whole or not at all, and read tolerantly, as Node's store.js
//! does (src/store.js:75-110): a temporary file renamed over the target, mode
//! 0600 in a 0700 directory; a missing or unreadable file reads as nothing.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_json::Value;

/// Each write in this process gets its own temporary name: Node uses only the
/// pid, which is enough for one thread, not for a server writing from many.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// The temporary file for `path`. It always ends in `.tmp`, never `.json`: Node
/// deletes a `sessions/*.json` it cannot parse as a dead half-write.
fn temp_for(path: &Path) -> std::path::PathBuf {
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{n}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// What was asked of the disk; `None`: there is no such thing.
///
/// # Errors
///
/// The disk does not give it.
pub fn there<T>(got: io::Result<T>) -> io::Result<Option<T>> {
    match got {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        got => got.map(Some),
    }
}

/// Write `text` to `path` atomically with the given mode (0600 for cdeck's files).
pub fn write_text_atomic(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    write_atomic(path, text.as_bytes(), mode)
}

/// A secret, in a folder that nobody else may look into.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|dir| !dir.is_dir()) {
        make_private_dir(dir)?;
        shut_to_others(dir)?;
    }
    write_atomic(path, bytes, 0o600)
}

/// On Windows a folder lets in whom the one above it does, until it is told otherwise. The system
/// itself (`S-1-5-18`) stays in: a backup and a virus scanner run as it.
#[cfg(windows)]
fn shut_to_others(dir: &Path) -> io::Result<()> {
    let name = |key| std::env::var(key).unwrap_or_default();
    let me = format!("{}\\{}:(OI)(CI)F", name("USERDOMAIN"), name("USERNAME"));
    let mut command = std::process::Command::new("icacls");
    command.arg(dir).args(["/inheritance:r", "/grant:r", &me]);
    command.arg("*S-1-5-18:(OI)(CI)F");
    let limit = std::time::Duration::from_secs(10);
    match super::proc::output(&mut command, limit)? {
        Some(_) => Ok(()),
        None => Err(io::Error::other("icacls did not shut the folder to others")),
    }
}

#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
const fn shut_to_others(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether another user of this machine could read the file. Windows keeps that with the folder.
#[must_use]
pub fn is_open_to_others(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Write `bytes` to `path` whole or not at all.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        make_private_dir(dir)?;
    }
    let tmp = temp_for(path);
    let result = (|| {
        let mut file = open_with_mode(&tmp, mode)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        set_mode(&tmp, mode);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// JSON as Node writes it: two-space indent, keys in their order, a final newline.
pub fn write_json_atomic(path: &Path, value: &impl Serialize, mode: u32) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    text.push('\n');
    write_text_atomic(path, &text, mode)
}

/// Tells a file from the one that took its place; `None` where there is none.
pub type Mark = Option<(std::time::SystemTime, u64, u64)>;

#[cfg(unix)]
fn number(of: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(of)
}

#[cfg(not(unix))]
const fn number(_: &fs::Metadata) -> u64 {
    0
}

#[must_use]
pub fn mark(path: &Path) -> Mark {
    let is = fs::metadata(path).ok()?;
    Some((is.modified().ok()?, is.len(), number(&is)))
}

/// What a tolerant read found.
#[derive(Debug)]
pub enum Read {
    Missing,
    /// There, but not readable or not JSON: callers treat it as empty and say so.
    Unreadable(String),
    Json(Value),
}

impl Read {
    /// What was read; one that is there and cannot be read is logged, and counts as missing.
    #[must_use]
    pub fn or_logged(self, name: &str) -> Option<Value> {
        match self {
            Self::Json(value) => Some(value),
            Self::Missing => None,
            Self::Unreadable(why) => {
                tracing::warn!(%why, "{name} is unreadable; the defaults are in use");
                None
            }
        }
    }
}

/// Read a JSON file without ever failing on its content.
#[must_use]
pub fn read_json(path: &Path) -> Read {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Read::Missing,
        Err(error) => Read::Unreadable(error.to_string()),
        Ok(text) => match serde_json::from_str(&text) {
            Ok(value) => Read::Json(value),
            Err(error) => Read::Unreadable(error.to_string()),
        },
    }
}

#[cfg(unix)]
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

#[cfg(not(unix))]
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_with_mode(path: &Path, mode: u32) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
}

#[cfg(not(unix))]
fn open_with_mode(path: &Path, _mode: u32) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Best effort, as in Node: the umask may have narrowed the mode at creation.
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_json_byte_for_byte_as_node_does_and_privately() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/dir/profiles.json");
        let value: Value =
            serde_json::from_str(r#"{"version":1,"profiles":{"b":{"x":1,"a":[]},"a":{}}}"#)
                .unwrap();
        write_json_atomic(&path, &value, 0o600).unwrap();
        // JSON.stringify(v, null, 2) + "\n", keys in insertion order.
        let node = "{\n  \"version\": 1,\n  \"profiles\": {\n    \"b\": {\n      \"x\": 1,\n      \"a\": []\n    },\n    \"a\": {}\n  }\n}\n";
        assert_eq!(fs::read_to_string(&path).unwrap(), node);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let litter: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(litter.len(), 1, "no temporary file left behind");
    }

    #[test]
    fn reads_missing_and_broken_files_as_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            read_json(&dir.path().join("none.json")),
            Read::Missing
        ));
        let broken = dir.path().join("broken.json");
        fs::write(&broken, "{\"half\":").unwrap();
        assert!(matches!(read_json(&broken), Read::Unreadable(_)));
        assert!(
            temp_for(&dir.path().join("x.json"))
                .to_string_lossy()
                .ends_with(".tmp")
        );
    }
}
