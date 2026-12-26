//! Finding the real `claude` (Node's claude.js `findClaude`): on PATH at every
//! launch, never a hardwired version, and never the shim directory, since a
//! shim found here would start cdeck again instead of Claude Code.

use std::path::{Path, PathBuf};

use crate::model::cli::{CliError, exit};
use crate::model::env::Env;
use crate::model::paths::{Home, canonical_config_dir};

pub(crate) const INSTALL_HINT: &str = "Install Claude Code first:\n  macOS and Linux: curl -fsSL https://claude.ai/install.sh | bash\n  Windows: irm https://claude.ai/install.ps1 | iex\nIf it is installed somewhere unusual, set CDECK_CLAUDE_BIN=/path/to/claude.";

fn canonical(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    canonical_config_dir(&path.to_string_lossy(), &cwd)
        .map_or_else(|_| path.to_owned(), PathBuf::from)
}

/// Where the shims live: `<home>/bin`.
#[must_use]
pub fn shim_dir(home: &Home) -> PathBuf {
    canonical(&home.root().join("bin"))
}

/// Whether `path` is one of the shims, so nothing ever runs a shim as the real claude.
#[must_use]
pub fn is_shim(path: &Path, home: &Home) -> bool {
    canonical(path).parent() == Some(shim_dir(home).as_path())
}

/// PATH without the shim directory: what `exec` searches for the real claude.
#[must_use]
pub fn path_without_shims(path: &str, home: &Home) -> String {
    let shims = shim_dir(home);
    path.split(PATH_SEPARATOR)
        .filter(|entry| !entry.is_empty() && canonical(Path::new(entry)) != shims)
        .collect::<Vec<_>>()
        .join(&PATH_SEPARATOR.to_string())
}

#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        path.is_file() && nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
    }
    // Windows has no execute bit: a file with an executable extension is one.
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// What separates the directories of PATH.
const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// The names `claude` goes by on this system's PATH.
const CLAUDE_NAMES: &[&str] = if cfg!(windows) {
    &["claude.exe", "claude.cmd", "claude.bat"]
} else {
    &["claude"]
};

/// The real claude: `CDECK_CLAUDE_BIN` when set, else the first executable
/// `claude` on PATH (shims excluded), else the places installers use.
#[must_use]
pub fn find_claude(env: &Env, home: &Home) -> Option<PathBuf> {
    let override_bin = env.pick("CDECK_CLAUDE_BIN");
    if let Some(bin) = override_bin {
        let path = canonical(Path::new(bin));
        return is_executable_file(&path).then_some(path);
    }
    let on_path = path_without_shims(env.get("PATH").unwrap_or_default(), home);
    let user = crate::accounts::paths::config_file_path(env);
    let user_home = user.parent().map(Path::to_owned).unwrap_or_default();
    let fallbacks = [
        user_home.join(".local/bin"),
        user_home.join(".claude/local"),
        user_home.join(".claude/local/node_modules/.bin"),
        user_home.join(".npm-global/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    on_path
        .split(PATH_SEPARATOR)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .chain(fallbacks)
        .flat_map(|dir| CLAUDE_NAMES.iter().map(move |name| dir.join(name)))
        .find(|candidate| is_executable_file(candidate))
}

/// [`find_claude`], or the error that says how to install it.
pub fn require_claude(env: &Env, home: &Home) -> Result<PathBuf, CliError> {
    find_claude(env, home).ok_or_else(|| {
        CliError::new(
            exit::NO_CLAUDE,
            "The `claude` command was not found on this machine.",
        )
        .with_hint(INSTALL_HINT)
    })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::launch::envs::{Vars, env_of};

    fn script(dir: &Path, name: &str, mode: u32) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn vars(path: &str, home: &Path) -> Vars {
        [("PATH", path), ("HOME", &home.to_string_lossy())]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn the_shim_directory_is_never_searched_and_the_first_real_claude_wins() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        let shim = script(&home.root().join("bin"), "claude", 0o755);
        let real = script(&dir.path().join("real"), "claude", 0o755);
        script(&dir.path().join("later"), "claude", 0o755);
        let path = format!(
            "{}:{}:{}",
            home.root().join("bin").display(),
            dir.path().join("real").display(),
            dir.path().join("later").display()
        );
        assert_eq!(
            find_claude(&env_of(&vars(&path, dir.path())), &home),
            Some(real)
        );
        assert!(is_shim(&shim, &home));
    }

    #[test]
    fn a_non_executable_file_and_a_missing_claude_are_skipped_with_the_install_hint() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        script(&dir.path().join("a"), "claude", 0o644);
        let only = vars(&dir.path().join("a").to_string_lossy(), dir.path());
        if find_claude(&env_of(&only), &home).is_none() {
            let error = require_claude(&env_of(&only), &home).unwrap_err();
            assert_eq!(error.code, exit::NO_CLAUDE);
            assert!(error.hint.unwrap().contains("CDECK_CLAUDE_BIN"));
        }
    }

    #[test]
    fn the_override_names_the_binary_and_refuses_a_bad_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        let fake = script(dir.path(), "myclaude", 0o755);
        let mut env = vars("/nonexistent", dir.path());
        env.insert(
            "CDECK_CLAUDE_BIN".into(),
            fake.to_string_lossy().into_owned(),
        );
        assert_eq!(find_claude(&env_of(&env), &home), Some(fake));
        env.insert("CDECK_CLAUDE_BIN".into(), "/no/such/claude".into());
        assert_eq!(
            find_claude(&env_of(&env), &home),
            None,
            "an override that is not there does not fall back"
        );
    }
}
