//! A folder of secrets, closed to everybody else on this machine.

use std::io;
use std::path::Path;

/// The question whose answer has [`sid_in`] it.
pub const WHO: [&str; 4] = ["/user", "/fo", "csv", "/nh"];

/// The account's id in what `whoami` says of it.
#[must_use]
pub fn sid_in(said: &str) -> Option<&str> {
    let id = said.split('"').find(|part| part.starts_with("S-1-"))?;
    Some(id.trim())
}

/// On Windows a folder lets in whom the one above it does, until it is told otherwise. The system
/// itself (`S-1-5-18`) stays in: a backup and a virus scanner run as it. Each folder is told once
/// by each run, so that one which an older cdeck left open is closed too.
#[cfg(windows)]
pub(super) fn shut_to_others(dir: &Path) -> io::Result<()> {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};
    static SHUT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let mut shut = SHUT.lock().unwrap_or_else(PoisonError::into_inner);
    if !shut.contains(dir) {
        let mut command = std::process::Command::new("icacls");
        command.arg(dir).args(["/inheritance:r", "/grant:r"]);
        command.args([
            format!("*{}:(OI)(CI)F", me()?),
            "*S-1-5-18:(OI)(CI)F".to_owned(),
        ]);
        ran(&mut command, "icacls did not shut the folder to others")?;
        shut.insert(dir.to_owned());
    }
    Ok(())
}

/// By its id: the names in the environment of an ssh session are no account that Windows knows.
#[cfg(windows)]
fn me() -> io::Result<String> {
    let why = "whoami did not say which account this is";
    let said = ran(std::process::Command::new("whoami").args(WHO), why)?;
    let id = String::from_utf8_lossy(&said);
    let id = sid_in(&id).map(str::to_owned);
    id.ok_or_else(|| io::Error::other(why))
}

#[cfg(windows)]
fn ran(command: &mut std::process::Command, why: &'static str) -> io::Result<Vec<u8>> {
    let limit = std::time::Duration::from_secs(10);
    super::proc::output(command, limit)?.ok_or_else(|| io::Error::other(why))
}

#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
pub(super) const fn shut_to_others(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_this_account_and_the_system_look_into_a_folder_of_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("keys");
        std::fs::create_dir(&at).unwrap();
        shut_to_others(&at).unwrap();
        std::fs::write(at.join("private"), "x").unwrap();
        let said = ran(std::process::Command::new("icacls").arg(&at), "no icacls").unwrap();
        let said = String::from_utf8_lossy(&said).into_owned();
        assert_eq!(said.matches(":(OI)(CI)(F)").count(), 2, "{said}");
        assert!(!said.contains("(I)"), "nothing comes from above: {said}");
        assert_eq!(std::fs::read_to_string(at.join("private")).unwrap(), "x");
    }
}
