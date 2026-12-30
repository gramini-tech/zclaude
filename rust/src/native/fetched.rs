//! What comes from elsewhere: a file at an address, an archive, a repository.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::model::web;
use crate::model::{api, pool, proc};

/// A slow line gets this long for one file.
const FETCH: Duration = Duration::from_mins(10);
const UNPACK: Duration = Duration::from_mins(2);
/// No file that is fetched is larger.
const MOST: usize = 256 << 20;

/// What unpacks an archive: `tar` where it can, which on Linux knows no zip.
type Way = fn(&Path, &Path) -> Command;
const WAYS: [Way; 3] = [by_tar, by_unzip, by_python];

fn by_tar(at: &Path, into: &Path) -> Command {
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(at).arg("-C").arg(into);
    tar
}

fn by_unzip(at: &Path, into: &Path) -> Command {
    let mut unzip = Command::new("unzip");
    unzip.args(["-q", "-o"]).arg(at).arg("-d").arg(into);
    unzip
}

fn by_python(at: &Path, into: &Path) -> Command {
    let mut python = Command::new("python3");
    python.args(["-I", "-m", "zipfile", "-e"]).arg(at).arg(into);
    python
}

/// Unpack the archive `at` where it lies, and take it away.
///
/// # Errors
///
/// Nothing here could unpack it.
pub async fn unpacked(at: PathBuf) -> Result<(), String> {
    let into = at.parent().unwrap_or(&at).to_owned();
    let is_zip = at.extension().is_some_and(|end| end == "zip");
    let ways = WAYS.iter().take(if is_zip { WAYS.len() } else { 1 });
    let mut why = String::new();
    for way in ways {
        let ran = proc::awaited(way(&at, &into), None, UNPACK).await;
        why = match ran {
            Ok(ran) if ran.ok => {
                let gone = pool::blocking(move || std::fs::remove_file(at)).await;
                return gone.map_err(|error| error.to_string());
            }
            Ok(ran) => ran.stderr.trim().to_owned(),
            Err(error) if why.is_empty() => error.to_string(),
            Err(_) => why,
        };
    }
    Err(format!("{} is not unpacked: {why}", at.display()))
}

/// The file at `address`.
///
/// # Errors
///
/// It is not reached, or larger than anything that cdeck fetches.
pub async fn bytes(address: &str) -> Result<Vec<u8>, String> {
    let failed =
        |error: reqwest::Error| format!("{address} is not fetched: {}", api::reason(&error));
    let client = web::client()
        .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
        .timeout(FETCH)
        .build()
        .map_err(failed)?;
    let answer = client.get(address).send().await.map_err(failed)?;
    let mut answer = answer.error_for_status().map_err(failed)?;
    let mut all = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(failed)? {
        all.extend_from_slice(&part);
        if all.len() > MOST {
            return Err(format!("{address} is larger than {} MB.", MOST >> 20));
        }
    }
    Ok(all)
}

/// Git as the person has it, for a repository elsewhere: with their logins, and nobody is asked
/// for one. `vars` are the variables of their shell.
#[must_use]
pub fn git(vars: Vec<(OsString, OsString)>) -> Command {
    let mut vars: BTreeMap<OsString, OsString> = vars.into_iter().collect();
    vars.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    vars.entry("GIT_SSH_COMMAND".into())
        .or_insert_with(|| "ssh -oBatchMode=yes".into());
    let mut git = Command::new("git");
    #[cfg(not(test))]
    git.env_clear();
    git.envs(vars);
    git
}

/// Whether git may be given this address: one of its own programs (`ext::`) or an option is none.
#[must_use]
pub fn is_address(url: &str) -> bool {
    let scheme = url.split_once("://").map(|(scheme, _)| scheme);
    let is_known = scheme.map_or_else(
        || {
            let host = url.split_once(':').map_or("", |(host, _)| host);
            host.len() > 1 && !host.contains('/') && !url.contains("::")
        },
        |scheme| ["https", "http", "ssh", "git", "file"].contains(&scheme),
    );
    is_known && !url.starts_with('-') && !url.contains(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_archive_is_unpacked_and_leaves_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        for new in [&from.join("in"), &to] {
            std::fs::create_dir_all(new).unwrap();
        }
        std::fs::write(from.join("in/tool"), "it").unwrap();
        let archive = to.join("a.tar.gz");
        let mut tar = Command::new("tar");
        tar.arg("-czf").arg(&archive).arg("-C").arg(&from).arg("in");
        assert!(proc::awaited(tar, None, UNPACK).await.unwrap().ok);
        unpacked(archive).await.unwrap();
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1);
        assert_eq!(std::fs::read(to.join("in/tool")).unwrap(), b"it");
        let broken = to.join("b.zip");
        std::fs::write(&broken, "no archive").unwrap();
        let why = unpacked(broken).await.unwrap_err();
        assert!(why.contains("b.zip is not unpacked"), "{why}");
    }
}
