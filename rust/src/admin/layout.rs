//! Where this zclaude lives and how it got there: the managed install in
//! `<home>/bin`, a build in a source checkout, or a binary somewhere else.

use std::path::{Path, PathBuf};

use crate::model::paths::Home;

/// How the running binary was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `<home>/bin/zclaude`, put there by the installer or `self install`.
    Managed,
    /// A cargo build inside a source checkout: updated with git and cargo.
    Checkout,
    /// Any other place (a package manager's, `/usr/local/bin`).
    Other,
}

impl Kind {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Checkout => "checkout",
            Self::Other => "other",
        }
    }
}

/// The file name of the binary on this platform.
#[must_use]
pub const fn binary_name() -> &'static str {
    if cfg!(windows) {
        "zclaude.exe"
    } else {
        "zclaude"
    }
}

/// The directory the managed install lives in.
#[must_use]
pub fn bin_dir(home: &Home) -> PathBuf {
    home.root().join("bin")
}

/// Where the managed install keeps the binary.
#[must_use]
pub fn managed_binary(home: &Home) -> PathBuf {
    bin_dir(home).join(binary_name())
}

/// `path` with its links followed, or as given when it does not exist.
#[must_use]
pub fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// How the binary at `exe` was installed (both sides resolved, so a home reached through a link still matches).
#[must_use]
pub fn kind_of(exe: &Path, home: &Home) -> Kind {
    let exe = resolved(exe);
    if exe == resolved(&managed_binary(home)) {
        return Kind::Managed;
    }
    let in_cargo_target = exe.ancestors().skip(1).any(|dir| {
        dir.file_name().is_some_and(|n| n == "target")
            && dir.parent().is_some_and(|p| p.join("Cargo.toml").exists())
    });
    if in_cargo_target {
        Kind::Checkout
    } else {
        Kind::Other
    }
}

/// The binary now running.
pub fn current_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_managed_binary_is_told_from_a_build_and_from_others() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        std::fs::create_dir_all(bin_dir(&home)).unwrap();
        std::fs::write(managed_binary(&home), "x").unwrap();
        assert_eq!(kind_of(&managed_binary(&home), &home), Kind::Managed);

        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("rust/target/release")).unwrap();
        std::fs::write(repo.join("rust/Cargo.toml"), "").unwrap();
        std::fs::write(repo.join("rust/target/release/zclaude"), "x").unwrap();
        assert_eq!(
            kind_of(&repo.join("rust/target/release/zclaude"), &home),
            Kind::Checkout
        );

        std::fs::create_dir_all(dir.path().join("usr")).unwrap();
        std::fs::write(dir.path().join("usr/zclaude"), "x").unwrap();
        assert_eq!(kind_of(&dir.path().join("usr/zclaude"), &home), Kind::Other);
    }
}
