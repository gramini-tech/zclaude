//! Which computer this is, as its system names it: another one for a copy of a disk, or of a home.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

/// A short name that only tells this computer from others. `None` where the system has none.
#[must_use]
pub fn id() -> Option<String> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    let read = || {
        let hash = Sha256::digest(system()?.as_bytes());
        Some(crate::model::paths::hex(&hash).chars().take(16).collect())
    };
    ID.get_or_init(read).clone()
}

#[cfg(target_os = "linux")]
fn system() -> Option<String> {
    let id = std::fs::read_to_string("/etc/machine-id").ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

#[cfg(target_os = "macos")]
fn system() -> Option<String> {
    said(
        "/usr/sbin/ioreg",
        &["-rd1", "-c", "IOPlatformExpertDevice"],
        "IOPlatformUUID",
    )
}

#[cfg(windows)]
fn system() -> Option<String> {
    let key = r"HKLM\SOFTWARE\Microsoft\Cryptography";
    said("reg", &["query", key, "/v", "MachineGuid"], "MachineGuid")
}

/// The last word of the line that names `what`.
#[cfg(not(target_os = "linux"))]
fn said(program: &str, args: &[&str], what: &str) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command.args(args);
    let limit = std::time::Duration::from_secs(3);
    let out = crate::model::proc::output(&mut command, limit).ok()??;
    let out = String::from_utf8_lossy(&out);
    let line = out.lines().find(|line| line.contains(what))?;
    let word = line.split_whitespace().next_back()?;
    Some(word.trim_matches('"').to_owned())
}
