//! Windows: the shims are the cdeck binary under two other names, hard-linked into the shim
//! directory. Started under one of them the binary does one thing ([`forward`]): run
//! `cdeck.exe exec [--wrapper] -- <arguments>` from the binary beside it and answer with its
//! exit code. With the kill switch's marker present it starts claude as the environment has it
//! instead, as the scripts do.
//!
//! The shim directory goes first on the user's PATH, which lives in `HKCU\Environment\Path`.
//! It is read and written through the registry, keeping the value's type (`REG_EXPAND_SZ`
//! usually): `setx` cuts a value at 1024 characters and writes it as `REG_SZ`. The write is
//! followed by the environment-change broadcast, or Explorer keeps handing new terminals the
//! PATH it started with.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};
use winreg::{RegKey, RegValue};

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::admin::layout::binary_name;
use crate::launch::claude_bin::{find_claude, is_executable_file};
use crate::launch::editors;
use crate::launch::envs::Vars;

use super::{
    Installed, Refreshed, Removed, Shim, TERMINAL_SHIM, WRAPPER_SHIM, make_shim_dir,
    path_with_first, path_without, shim_dir, wrapper_path,
};

/// `ERROR_NOT_SAME_DEVICE`: a link cannot cross volumes, so the shim is copied.
const NOT_SAME_DEVICE: i32 = 17;

/// Run this shim: the claude it stands for, and that process's exit code.
pub fn forward(shim: Shim, exe: &Path, args: &[OsString]) -> ExitCode {
    // Ctrl-C and Ctrl-Break belong to the claude that runs, which handles them itself; the
    // forwarder has to still be there when it answers.
    let held = Arc::new(AtomicBool::new(false));
    let signals = [signal_hook::consts::SIGINT, signal_hook::consts::SIGBREAK];
    let _ = signals.map(|signal| signal_hook::flag::register(signal, Arc::clone(&held)));
    exe.parent().map_or(ExitCode::FAILURE, |dir| {
        let binary = dir.join(binary_name());
        let plain = plain_command(shim, dir, args);
        let mut command = plain.unwrap_or_else(|| shim.command(&binary, args));
        answer(command.status(), &binary)
    })
}

fn answer(status: io::Result<ExitStatus>, binary: &Path) -> ExitCode {
    match status {
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(error) => {
            eprintln!(
                "cdeck: cannot start the cdeck beside this shim ({}): {error}",
                binary.display()
            );
            ExitCode::FAILURE
        }
    }
}

/// With the kill switch's marker present, claude as the environment has it; else `None`.
fn plain_command(shim: Shim, dir: &Path, args: &[OsString]) -> Option<Command> {
    let home = Home::at(dir.parent()?);
    if !home.off_marker().exists() {
        return None;
    }
    // The editor passes its own claude first; the wrapper starts it as the editor asked.
    let skip = usize::from(shim == Shim::Wrapper);
    let program = match shim {
        // The next claude on PATH, the shim directory left out.
        Shim::Terminal => find_claude(&Env::process(), &home)?,
        Shim::Wrapper => {
            let bin = PathBuf::from(args.first()?);
            is_executable_file(&bin).then_some(bin)?
        }
    };
    let mut command = Command::new(program);
    command.args(args.iter().skip(skip));
    Some(command)
}

/// Write both shims beside the binary they forward to, put the shim directory first on the
/// user's PATH, and point the editors at the wrapper.
pub(super) fn install(home: &Home, vars: &Vars) -> io::Result<Installed> {
    let dir = shim_dir(home);
    make_shim_dir(&dir)?;
    let binary = dir.join(binary_name());
    if !binary.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{} is not there; the shims forward to it (`cdeck self install` puts it there)",
                binary.display()
            ),
        ));
    }
    let copies = link_shims(&dir, &binary)?;
    let user_path = edit_user_path(&dir, true)?;
    let wrapper = wrapper_path(home);
    let editors = editors::point_editors_at(Some(&wrapper), vars);
    Ok(Installed {
        dir,
        wrapper,
        rc: Vec::new(),
        user_path,
        copies,
        editors,
    })
}

/// Remove both shims and the editors' wrapper setting. The directory stays on the user's PATH:
/// cdeck.exe is in it too.
pub(super) fn uninstall(home: &Home, vars: &Vars) -> io::Result<Removed> {
    let editors = editors::point_editors_at(None, vars);
    let dir = shim_dir(home);
    for name in [TERMINAL_SHIM, WRAPPER_SHIM] {
        match fs::remove_file(dir.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(Removed {
        rc: Vec::new(),
        editors,
    })
}

/// After the binary changed: link every shim that is there to it again.
#[expect(clippy::unnecessary_wraps)] // as the one for Unix
pub(super) fn refresh(dir: &Path, program: &Path) -> io::Result<Refreshed> {
    let mut done = Refreshed::default();
    if !program.is_file() {
        return Ok(done);
    }
    for name in [TERMINAL_SHIM, WRAPPER_SHIM] {
        let at = dir.join(name);
        let Ok(current) = same_bytes(&at, program) else {
            continue;
        };
        if !current && let Err(error) = link(&at, program, &mut done) {
            done.failed = Some(format!("{}: {error}", at.display()));
        }
    }
    Ok(done)
}

/// The shims that are not the binary's bytes, and those that are copies.
pub(super) fn out_of_date(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let binary = dir.join(binary_name());
    let mut stale = Vec::new();
    let mut copies = Vec::new();
    for name in [TERMINAL_SHIM, WRAPPER_SHIM] {
        let at = dir.join(name);
        if !at.is_file() {
            continue;
        }
        // One name for the file: a copy, not a link (cdeck_win::link_count; std's is unstable).
        if cdeck_win::link_count(&at).is_some_and(|links| links < 2) {
            copies.push(at.clone());
        }
        let current = binary.is_file() && same_bytes(&at, &binary).unwrap_or(false);
        if !current {
            stale.push(at);
        }
    }
    (stale, copies)
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(fs::read(a)? == fs::read(b)?)
}

/// Both shims, linked to `binary`.
fn link_shims(dir: &Path, binary: &Path) -> io::Result<Vec<PathBuf>> {
    let mut done = Refreshed::default();
    for name in [TERMINAL_SHIM, WRAPPER_SHIM] {
        link(&dir.join(name), binary, &mut done)?;
    }
    Ok(done.copies)
}

/// `at` as a hard link to `binary` (a shim still running is moved aside first), or a copy when
/// they are on different volumes.
fn link(at: &Path, binary: &Path, done: &mut Refreshed) -> io::Result<()> {
    let aside = at.with_extension("old");
    let _ = fs::remove_file(&aside);
    if fs::remove_file(at).is_err() {
        let _ = fs::rename(at, &aside);
    }
    let copied = match fs::hard_link(binary, at) {
        Ok(()) => false,
        Err(error) if error.raw_os_error() == Some(NOT_SAME_DEVICE) => {
            fs::copy(binary, at)?;
            true
        }
        Err(error) => return Err(error),
    };
    let _ = fs::remove_file(&aside);
    let list = if copied {
        &mut done.copies
    } else {
        &mut done.relinked
    };
    list.push(at.to_path_buf());
    Ok(())
}

/// Put `dir` first on the user's PATH, or take it off: whether the value changed.
pub(super) fn edit_user_path(dir: &Path, add: bool) -> io::Result<bool> {
    // The directory comes as `C:/Users/...` (the crate's one path form); PATH carries backslashes.
    let dir = dir.to_string_lossy().replace('/', "\\");
    let (environment, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
    let current = match environment.get_raw_value("Path") {
        Ok(value) => Some(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let text = current.as_ref().map(decode);
    let next = if add {
        path_with_first(text.as_deref(), &dir, ';')
    } else {
        text.as_deref().and_then(|t| path_without(t, &dir, ';'))
    };
    let Some(next) = next else {
        return Ok(false);
    };
    if next.is_empty() && !add {
        environment.delete_value("Path")?;
    } else {
        let vtype = current
            .as_ref()
            .map_or(RegType::REG_EXPAND_SZ, |v| v.vtype.clone());
        environment.set_raw_value(
            "Path",
            &RegValue {
                bytes: encode(&next),
                vtype,
            },
        )?;
    }
    cdeck_win::environment_changed();
    Ok(true)
}

/// A registry string as text: UTF-16, cut at its closing zero.
fn decode(value: &RegValue) -> String {
    super::utf16_text(&value.bytes)
}

fn encode(text: &str) -> Vec<u8> {
    super::utf16_bytes(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shim directory with `cdeck.exe` holding `bytes`.
    fn installed(bytes: &[u8]) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let binary = bin.join(binary_name());
        fs::write(&binary, bytes).unwrap();
        (dir, bin, binary)
    }

    fn shims(bin: &Path) -> Vec<PathBuf> {
        [TERMINAL_SHIM, WRAPPER_SHIM]
            .iter()
            .map(|n| bin.join(n))
            .collect()
    }

    #[test]
    fn shims_are_links_to_the_binary_and_are_relinked_only_after_a_replacement() {
        let (_dir, bin, binary) = installed(b"version one");
        assert!(
            link_shims(&bin, &binary).unwrap().is_empty(),
            "both are links, no copies"
        );
        for at in shims(&bin) {
            assert_eq!(fs::read(&at).unwrap(), b"version one");
            assert!(
                cdeck_win::link_count(&at).unwrap() >= 2,
                "{} is a hard link",
                at.display()
            );
        }
        assert_eq!(out_of_date(&bin), (Vec::new(), Vec::new()));
        assert_eq!(
            refresh(&bin, &binary).unwrap(),
            Refreshed::default(),
            "nothing to do while the bytes are the binary's"
        );
        // What an update does (update::replace_binary): the old file is renamed aside and the
        // new one takes its name, so the links keep the old bytes.
        fs::rename(&binary, bin.join("cdeck.old")).unwrap();
        fs::write(&binary, b"version two").unwrap();
        assert_eq!(
            out_of_date(&bin),
            (shims(&bin), Vec::new()),
            "the doctor fails on both"
        );
        let done = refresh(&bin, &binary).unwrap();
        assert_eq!(done.relinked, shims(&bin));
        assert_eq!((done.copies, done.failed.clone()), (Vec::new(), None));
        assert_eq!(out_of_date(&bin), (Vec::new(), Vec::new()));
        for at in shims(&bin) {
            assert_eq!(fs::read(&at).unwrap(), b"version two");
        }
    }

    #[test]
    fn with_the_kill_switch_on_the_wrapper_starts_what_the_editor_named() {
        let (dir, bin, binary) = installed(b"a program");
        let args = [binary.clone().into_os_string(), "--version".into()];
        assert!(plain_command(Shim::Wrapper, &bin, &args).is_none());
        fs::write(Home::at(dir.path()).off_marker(), "").unwrap();
        let command = plain_command(Shim::Wrapper, &bin, &args).unwrap();
        assert_eq!(command.get_program(), binary);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--version"]);
    }

    #[test]
    fn a_copy_is_told_from_a_link() {
        let (_dir, bin, _binary) = installed(b"the binary");
        fs::write(bin.join(TERMINAL_SHIM), b"the binary").unwrap();
        assert_eq!(
            out_of_date(&bin),
            (Vec::new(), vec![bin.join(TERMINAL_SHIM)]),
            "the same bytes, but a file of its own: a copy"
        );
        fs::write(bin.join(TERMINAL_SHIM), b"older bytes").unwrap();
        assert_eq!(
            out_of_date(&bin).0,
            vec![bin.join(TERMINAL_SHIM)],
            "and stale"
        );
    }
}
