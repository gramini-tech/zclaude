//! The bash that commands run in, and how a program gets its arguments unchanged.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The bash that commands run in. Windows has none on its PATH, or has the one of its Linux
/// subsystem, for which this machine's files and programs are elsewhere: there it is the one that
/// comes with Git, or the one that Claude Code is told of.
#[must_use]
pub fn bash() -> &'static OsStr {
    static FOUND: OnceLock<OsString> = OnceLock::new();
    FOUND.get_or_init(|| {
        let near = if cfg!(windows) {
            let told = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH");
            let path = std::env::var_os("PATH").unwrap_or_default();
            beside_git(told, &path, std::env::var_os("ProgramFiles"))
        } else {
            None
        };
        near.map_or_else(|| "bash".into(), PathBuf::into_os_string)
    })
}

fn beside_git(told: Option<OsString>, path: &OsStr, programs: Option<OsString>) -> Option<PathBuf> {
    // Git's own folder on the PATH is `cmd` or `bin`, or `mingw64/bin` within its shell.
    let gits = std::env::split_paths(path).filter(|folder| folder.join("git.exe").is_file());
    let homes = gits.flat_map(|folder| {
        let above = folder.ancestors().skip(1).take(2);
        above.map(Path::to_owned).collect::<Vec<_>>()
    });
    let usual = programs.map(|folder| Path::new(&folder).join("Git"));
    told.map(PathBuf::from)
        .into_iter()
        .chain(
            homes
                .chain(usual)
                .map(|home| home.join("bin").join("bash.exe")),
        )
        .find(|program| program.is_file())
}

/// `program` with `args`, each of which reaches it as it is. Windows hands a program one line, and
/// the bash that comes with Git takes it apart by rules of its own, where `\\` becomes `\`.
#[must_use]
pub fn command(program: &OsStr, args: &[OsString]) -> Command {
    let mut command = Command::new(program);
    give(&mut command, args);
    command
}

#[cfg(not(windows))]
fn give(command: &mut Command, args: &[OsString]) {
    command.args(args);
}

#[cfg(windows)]
fn give(command: &mut Command, args: &[OsString]) {
    use std::os::windows::process::CommandExt as _;
    let program = PathBuf::from(command.get_program());
    let name = program.file_stem().unwrap_or_default();
    let is_shell = |shell: &str| name.eq_ignore_ascii_case(shell);
    if is_shell("bash") || is_shell("sh") {
        for arg in args {
            command.raw_arg(quoted(&arg.to_string_lossy()));
        }
    } else {
        command.args(args);
    }
}

/// `arg` as Cygwin's runtime, which is in Git's bash, reads it back (`globify` in its `dcrt0.cc`).
#[cfg(any(windows, test))]
fn quoted(arg: &str) -> String {
    // It leaves alone what begins like a path, so the first letter of one stands by itself.
    let is_path = match arg.as_bytes() {
        [drive, b':', ..] => drive.is_ascii_alphabetic(),
        bytes => bytes.starts_with(br"\\"),
    };
    let (first, rest) = arg.split_at(usize::from(is_path));
    let first = match first {
        "" => String::new(),
        first => format!("'{}'", first.replace('\\', r"\\")),
    };
    let rest = rest.replace('\\', r"\\").replace('"', r#"\""#);
    format!("{first}\"{rest}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_windows_bash_is_the_one_that_comes_with_git() {
        let dir = tempfile::tempdir().unwrap();
        let (git, other) = (dir.path().join("Git"), dir.path().join("System32"));
        for file in ["Git/cmd/git.exe", "Git/bin/bash.exe", "System32/bash.exe"] {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let path = std::env::join_paths([other.clone(), git.join("cmd")]).unwrap();
        let found = git.join("bin").join("bash.exe");
        assert_eq!(beside_git(None, &path, None), Some(found.clone()));
        let told = other.join("bash.exe");
        assert_eq!(
            beside_git(Some(told.clone().into()), &path, None),
            Some(told)
        );
        let away = Some(dir.path().into());
        assert_eq!(
            beside_git(Some("gone".into()), OsStr::new(""), away),
            Some(found)
        );
        assert_eq!(beside_git(None, other.as_os_str(), None), None);
    }

    #[test]
    fn what_bash_is_given_reaches_it_as_it_is() {
        let given = [
            r"a\b \d+ \\ c",
            r#"say "hi" \"x\" 'y' $HOME `z`"#,
            "two\nlines *.txt {a,b} ~",
            r"ends in \",
            r"C:\a b\c.sh",
            r#"C:\a\b.exe "x y""#,
            r"\\host\share",
            "",
        ];
        for one in given {
            let script = r#"printf '%s' "$1""#;
            let args = ["-c", script, "bash", one].map(OsString::from);
            let ran = command(bash(), &args).output().unwrap();
            let got = String::from_utf8(ran.stdout).unwrap();
            assert_eq!(got, one);
        }
    }

    #[test]
    fn an_argument_is_quoted_as_git_s_bash_reads_it() {
        for (arg, line) in [
            (r"s/\\d/x/", r#""s/\\\\d/x/""#),
            (r#"a "b""#, r#""a \"b\"""#),
            (r#"C:\a "b""#, r#"'C'":\\a \"b\"""#),
            (r"\\host\share", r#"'\\'"\\host\\share""#),
        ] {
            assert_eq!(quoted(arg), line);
        }
    }
}
