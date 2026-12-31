//! Linux's Landlock: a process gives rights up, for itself and for everything it starts. Rights
//! are only ever granted below a path, so what is hidden is left out by granting everything
//! beside it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use landlock::{
    ABI, AccessFs, BitFlags, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus,
    path_beneath_rules,
};

/// What the oldest kernels still in use know; a newer one does no more here.
const LEVEL: ABI = ABI::V3;

/// Whether this kernel can do it.
#[must_use]
pub fn is_there() -> bool {
    // Its own list of security modules, where it is to be seen.
    match std::fs::read_to_string("/sys/kernel/security/lsm") {
        Ok(modules) => modules.split(',').any(|m| m.trim() == "landlock"),
        // Else a thread tries it on itself.
        Err(_) => std::thread::spawn(|| enter(&[PathBuf::from("/")], &[]).is_ok())
            .join()
            .unwrap_or(false),
    }
}

/// From here on this thread, and what it becomes or starts, writes only below `write` and does
/// not read `hide`.
pub fn enter(write: &[PathBuf], hide: &[PathBuf]) -> Result<(), String> {
    let status = restrict(write, hide).map_err(|e| e.to_string())?;
    if status == RulesetStatus::NotEnforced {
        return Err("this kernel has no Landlock".to_owned());
    }
    Ok(())
}

fn restrict(write: &[PathBuf], hide: &[PathBuf]) -> Result<RulesetStatus, RulesetError> {
    let writing: BitFlags<AccessFs> = AccessFs::from_write(LEVEL);
    let mut rules = Ruleset::default().handle_access(writing)?;
    if !hide.is_empty() {
        rules = rules.handle_access(AccessFs::ReadFile)?;
    }
    let mut rules = rules
        .create()?
        .add_rules(path_beneath_rules(write, writing))?;
    if !hide.is_empty() {
        rules = rules.add_rules(path_beneath_rules(beside(hide), AccessFs::ReadFile))?;
    }
    Ok(rules.restrict_self()?.ruleset)
}

/// Paths that together hold everything but `hide`.
fn beside(hide: &[PathBuf]) -> BTreeSet<PathBuf> {
    let above: BTreeSet<&Path> = hide
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    let mut open = BTreeSet::new();
    for folder in &above {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if !above.contains(path.as_path()) && !hide.contains(&path) {
                open.insert(path);
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CUDA gives its threads names, and does not start where it cannot.
    #[test]
    fn a_program_within_can_name_its_threads() {
        if !is_there() {
            return;
        }
        std::thread::spawn(|| {
            enter(&super::super::quiet::temporary(), &[]).unwrap();
            let names = "echo counting > /proc/self/task/$$/comm";
            let ran = std::process::Command::new("sh")
                .args(["-c", names])
                .status();
            assert!(ran.unwrap().success());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_thread_that_went_in_cannot_write_outside_or_read_what_is_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::spelling::real(dir.path()).unwrap();
        let (inside, outside) = (base.join("in"), base.join("out"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("token"), "secret").unwrap();
        std::fs::write(outside.join("open"), "x").unwrap();
        if !is_there() {
            return;
        }
        std::thread::spawn(move || {
            enter(std::slice::from_ref(&inside), &[outside.join("token")]).unwrap();
            assert!(std::fs::write(inside.join("a"), "x").is_ok());
            assert!(std::fs::write(outside.join("a"), "x").is_err());
            assert!(std::fs::remove_file(outside.join("open")).is_err());
            assert!(std::fs::read(outside.join("open")).is_ok());
            assert!(std::fs::read(outside.join("token")).is_err());
        })
        .join()
        .unwrap();
    }
}
