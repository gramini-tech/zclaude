//! Putting this binary where `zclaude` is found, and taking it out again
//! (`self install`, the file half of `self uninstall`). The same marks and
//! directories as the Node installer used, so one uninstall reads both.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::admin::layout::{bin_dir, binary_name, managed_binary};

/// The comment on the PATH line the installer adds to a shell profile.
pub const PATH_MARK: &str = "# added by the zclaude installer";

/// What `self install` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub binary: PathBuf,
    /// A link in a directory already on `PATH`, when one was made.
    pub link: Option<PathBuf>,
    /// The shell profile a PATH line was added to.
    pub profile: Option<PathBuf>,
    /// Why the command may not be found in a new terminal.
    pub note: Option<String>,
}

fn path_has(dir: &Path, env: &Env) -> bool {
    std::env::split_paths(env.get("PATH").unwrap_or_default()).any(|entry| entry == dir)
}

fn user_home(env: &Env) -> Option<PathBuf> {
    env.pick("HOME")
        .or_else(|| env.pick("USERPROFILE"))
        .map(PathBuf::from)
}

/// The shell profile a PATH line belongs in: by `SHELL`, as the Node installer chose.
fn profile_for(env: &Env, os: &str) -> Option<PathBuf> {
    let home = user_home(env)?;
    let shell = env.get("SHELL").unwrap_or_default();
    match Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sh")
    {
        "zsh" => Some(home.join(".zshrc")),
        "bash" if os == "macos" => Some(home.join(".bash_profile")),
        "bash" => Some(home.join(".bashrc")),
        "fish" => None,
        _ => Some(home.join(".profile")),
    }
}

/// Copy `from` to `to` through a temporary file and one rename, mode 0755.
fn copy_atomic(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let staged = to.with_file_name(format!(".zclaude-install-{}.tmp", std::process::id()));
    let result = fs::copy(from, &staged)
        .and_then(|_| crate::admin::update::make_executable(&staged))
        .and_then(|()| crate::admin::update::replace_binary(&staged, to));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    let _ = fs::remove_file(at);
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
fn link(_target: &Path, _at: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("links are not made on this platform"))
}

/// A link already there that is ours to replace: absent, or a link into the old Node app or to this binary.
fn replaceable(at: &Path, home: &Home, binary: &Path) -> bool {
    match fs::read_link(at) {
        Ok(target) => target == binary || target.starts_with(home.root().join("app")),
        Err(_) => !at.exists(),
    }
}

/// Install the running binary at `<home>/bin/zclaude` (a no-op when it already is that file),
/// then make `zclaude` findable: a link in `~/.local/bin` or `~/bin` when one is on `PATH`, else a
/// PATH line in the shell profile.
pub fn install_self(exe: &Path, home: &Home, env: &Env, os: &str) -> std::io::Result<Installed> {
    let mut done = place_binary(exe, home, env, os)?;
    // The binary is in place under its own name; the shims, which are the binary under other
    // names (Windows), link to it again.
    if let Err(error) = crate::launch::shims::refresh(home, &done.binary)
        && done.note.is_none()
    {
        done.note = Some(format!(
            "the shims in {} still start the old binary: {error}; `zclaude setup shims` relinks them",
            bin_dir(home).display()
        ));
    }
    Ok(done)
}

/// Copy the running binary to `<home>/bin/zclaude` and make `zclaude` findable.
fn place_binary(exe: &Path, home: &Home, env: &Env, os: &str) -> std::io::Result<Installed> {
    let binary = managed_binary(home);
    let same = fs::canonicalize(exe).ok() == fs::canonicalize(&binary).ok();
    if !same {
        copy_atomic(exe, &binary)?;
    }
    let mut done = Installed {
        binary: binary.clone(),
        ..Installed::default()
    };
    let dir = bin_dir(home);
    let user = user_home(env);
    let candidates = user
        .iter()
        .flat_map(|h| [h.join(".local/bin"), h.join("bin")]);
    let linkable = candidates
        .filter(|d| path_has(d, env) && d.is_dir())
        .map(|d| d.join(binary_name()))
        .find(|at| replaceable(at, home, &binary));
    if let Some(at) = linkable
        && link(&binary, &at).is_ok()
    {
        done.link = Some(at);
        return Ok(done);
    }
    if path_has(&dir, env) {
        return Ok(done);
    }
    if env.flag("ZCLAUDE_INSTALL_NO_RC") {
        done.note = Some(format!(
            "{} is not on PATH; add it yourself: export PATH=\"{}:$PATH\"",
            dir.display(),
            dir.display()
        ));
        return Ok(done);
    }
    match profile_for(env, os) {
        Some(profile) => {
            let existing = fs::read_to_string(&profile).unwrap_or_default();
            if !existing.contains(PATH_MARK) {
                // The line goes on a line of its own and adds nothing else, so removing it
                // gives the file back as it was.
                let line = format!("export PATH=\"{}:$PATH\" {PATH_MARK}\n", dir.display());
                let mut text = existing;
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&line);
                write_keeping_mode(&profile, &text)?;
                done.profile = Some(profile);
            }
        }
        None => {
            done.note = Some(format!(
                "Add {} to your PATH (fish: fish_add_path {}).",
                dir.display(),
                dir.display()
            ));
        }
    }
    Ok(done)
}

/// Write a shell profile in place, keeping its mode.
fn write_keeping_mode(path: &Path, text: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    crate::model::store::write_text_atomic(path, text, mode)
}

/// What `remove_traces` took out.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Traces {
    /// Links in `~/.local/bin` or `~/bin` to this binary or the old Node app.
    pub links: Vec<PathBuf>,
    /// Shell profiles a PATH line was taken out of.
    pub profiles: Vec<PathBuf>,
}

/// Take out what `install_self` and the Node installer added outside the home:
/// links to this binary (or the old app) and PATH lines.
pub fn remove_traces(home: &Home, env: &Env) -> Traces {
    let mut removed = Traces::default();
    let Some(user) = user_home(env) else {
        return removed;
    };
    let binary = managed_binary(home);
    for at in [
        user.join(".local/bin").join(binary_name()),
        user.join("bin").join(binary_name()),
    ] {
        let ours =
            fs::read_link(&at).is_ok_and(|t| t == binary || t.starts_with(home.root().join("app")));
        if ours && fs::remove_file(&at).is_ok() {
            removed.links.push(at);
        }
    }
    for name in [".zshrc", ".bashrc", ".bash_profile", ".profile"] {
        let path = user.join(name);
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if !text.contains(PATH_MARK) {
            continue;
        }
        let kept: Vec<&str> = text
            .split('\n')
            .filter(|l| !l.contains(PATH_MARK))
            .collect();
        if write_keeping_mode(&path, &kept.join("\n")).is_ok() {
            removed.profiles.push(path);
        }
    }
    removed
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    struct World {
        _dir: tempfile::TempDir,
        home: Home,
        user: PathBuf,
        exe: PathBuf,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        fs::create_dir_all(&user).unwrap();
        let exe = dir.path().join("built-zclaude");
        fs::write(&exe, "binary").unwrap();
        World {
            home: Home::at(user.join(".zclaude")),
            user,
            exe,
            _dir: dir,
        }
    }

    fn env_of(user: &Path, path: &str, shell: &str) -> Env {
        Env::from_pairs([
            ("HOME", user.to_str().unwrap()),
            ("PATH", path),
            ("SHELL", shell),
        ])
    }

    #[test]
    fn the_binary_lands_in_the_managed_directory_and_is_linked_when_a_path_dir_exists() {
        let w = world();
        let local = w.user.join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        let env = env_of(&w.user, local.to_str().unwrap(), "/bin/zsh");
        let done = install_self(&w.exe, &w.home, &env, "macos").unwrap();
        assert_eq!(fs::read_to_string(&done.binary).unwrap(), "binary");
        assert_eq!(done.link, Some(local.join("zclaude")));
        assert_eq!(fs::read_link(local.join("zclaude")).unwrap(), done.binary);
        assert!(done.profile.is_none());
        let again = install_self(&done.binary, &w.home, &env, "macos").unwrap();
        assert_eq!(
            again.link, done.link,
            "running the managed binary again changes nothing"
        );
    }

    #[test]
    fn without_a_path_dir_a_profile_line_is_added_once_and_removed_again() {
        let w = world();
        let env = env_of(&w.user, "/usr/bin", "/bin/zsh");
        let rc = w.user.join(".zshrc");
        fs::write(&rc, "export A=1\n").unwrap();
        let done = install_self(&w.exe, &w.home, &env, "macos").unwrap();
        assert_eq!(done.profile.as_deref(), Some(rc.as_path()));
        let text = fs::read_to_string(&rc).unwrap();
        assert!(text.contains(&format!("{}:$PATH", bin_dir(&w.home).display())));
        assert!(
            install_self(&w.exe, &w.home, &env, "macos")
                .unwrap()
                .profile
                .is_none()
        );
        assert_eq!(
            fs::read_to_string(&rc).unwrap().matches(PATH_MARK).count(),
            1
        );
        assert_eq!(remove_traces(&w.home, &env).profiles, vec![rc.clone()]);
        assert_eq!(fs::read_to_string(&rc).unwrap().trim(), "export A=1");
    }

    #[test]
    fn a_regular_file_in_the_way_is_not_replaced() {
        let w = world();
        let local = w.user.join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        fs::write(local.join("zclaude"), "someone else's").unwrap();
        let env = env_of(&w.user, local.to_str().unwrap(), "/bin/fish");
        let done = install_self(&w.exe, &w.home, &env, "linux").unwrap();
        assert!(done.link.is_none());
        assert_eq!(
            fs::read_to_string(local.join("zclaude")).unwrap(),
            "someone else's"
        );
        assert!(
            done.note.is_some(),
            "fish has no profile line, so the person is told"
        );
    }

    #[test]
    fn a_link_into_the_old_node_app_is_taken_over() {
        let w = world();
        let local = w.user.join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        std::os::unix::fs::symlink(w.home.root().join("app/zclaude"), local.join("zclaude"))
            .unwrap();
        let env = env_of(&w.user, local.to_str().unwrap(), "/bin/zsh");
        let done = install_self(&w.exe, &w.home, &env, "macos").unwrap();
        assert_eq!(fs::read_link(local.join("zclaude")).unwrap(), done.binary);
        assert_eq!(
            remove_traces(&w.home, &env).links,
            vec![local.join("zclaude")]
        );
    }

    #[test]
    fn install_then_remove_leaves_the_shell_rc_as_it_was() {
        let w = world();
        let env = env_of(&w.user, "/usr/bin", "/bin/zsh");
        let rc = w.user.join(".zshrc");
        std::fs::write(&rc, "alias a=b\n").unwrap();
        for cycle in 1..=3 {
            install_self(&w.exe, &w.home, &env, "macos").unwrap();
            remove_traces(&w.home, &env);
            assert_eq!(
                std::fs::read_to_string(&rc).unwrap(),
                "alias a=b\n",
                "after cycle {cycle}"
            );
        }
    }
}
