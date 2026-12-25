//! The variables of the person's own shell. A session is often started by the daemon, which the
//! system started: its PATH has none of what their shell adds. The shell is asked once, beside
//! everything else, and commands that start before it answered run with what there is.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::tools::shell::ShellEnv;
use crate::model::env::Env;

/// Slower than this, a start-up file waits for something it will not get.
const LIMIT: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_mins(1);
const MARK: &str = "cdeck-env-begins";

/// Begin to find out; `more` is added to them, and wins.
#[must_use]
pub fn find(env: &Env, more: Vec<(String, String)>) -> Arc<ShellEnv> {
    let found: Arc<ShellEnv> = Arc::default();
    let (slot, env) = (Arc::clone(&found), env.clone());
    std::thread::spawn(move || {
        let mut all = whole(&env);
        all.extend(more.into_iter().map(|(k, v)| (k.into(), v.into())));
        let _ = slot.set(all);
    });
    found
}

/// Those found, once they are: they say where programs are. `None` when that takes too long.
#[must_use]
pub fn wait(env: &ShellEnv) -> Option<&Vec<(OsString, OsString)>> {
    let until = Instant::now() + LIMIT;
    while env.get().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    env.get()
}

/// The program called `name`: on this process's `PATH`, else on that of the person's shell, which
/// is asked again only once a minute.
#[must_use]
pub fn program(env: &Env, name: &str) -> Option<PathBuf> {
    static ASKED: Mutex<Option<(String, Instant, Env)>> = Mutex::new(None);
    if let Some(found) = env.program(name) {
        return Some(found);
    }
    // A test names the shell that it means: the person's own would lead it to their real programs.
    if cfg!(windows) || (cfg!(test) && env.get("SHELL").is_none()) {
        return None;
    }
    let shell = shell_of(env);
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    let fresh = |(of, at, _): &(String, Instant, Env)| *of == shell && at.elapsed() < AGAIN;
    if !asked.as_ref().is_some_and(fresh) {
        let all = ask(&shell).unwrap_or_default();
        let path = all.iter().find(|(name, _)| name == OsStr::new("PATH"));
        let path = path.map(|(_, path)| path.to_string_lossy().into_owned());
        let its = Env::from_pairs([("PATH", path.as_deref().unwrap_or_default())]);
        *asked = Some((shell, Instant::now(), its));
    }
    asked.as_ref().and_then(|(_, _, its)| its.program(name))
}

/// All of them, waited for: for a program whose own parts read them as it starts. Where the shell
/// does not say, this process's.
#[must_use]
pub fn whole(env: &Env) -> Vec<(OsString, OsString)> {
    let asked = cfg!(unix).then(|| ask(&shell_of(env))).flatten();
    asked.unwrap_or_else(|| {
        std::env::vars_os()
            .filter(|(name, _)| !is_of_a_session(name))
            .collect()
    })
}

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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let name = Path::new(program).file_stem().unwrap_or_default();
        if ["bash", "sh"]
            .iter()
            .any(|shell| name.eq_ignore_ascii_case(shell))
        {
            for arg in args {
                command.raw_arg(quoted(&arg.to_string_lossy()));
            }
            return command;
        }
    }
    command.args(args);
    command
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

fn shell_of(env: &Env) -> String {
    env.get("SHELL").unwrap_or("/bin/sh").to_owned()
}

/// Whether a variable belongs to the Claude Code session that this process was started from: one
/// that a new session must not take for its own. Those that a person sets are in their settings
/// or their shell, and come from there.
fn is_of_a_session(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    ["CLAUDE", "ANTHROPIC_"]
        .iter()
        .any(|start| name.starts_with(start))
        || ["CDECK_EXEC_DEPTH", "CDECK_HOST", "CDECK_ROUTER"].contains(&name.as_ref())
}

fn ask(shell: &str) -> Option<Vec<(OsString, OsString)>> {
    let mut command = Command::new(shell);
    // Interactive too: many put their PATH where only interactive shells read it.
    command.args(["-l", "-i", "-c", &format!("echo; echo {MARK}; env")]);
    for (name, _) in std::env::vars_os().filter(|(name, _)| is_of_a_session(name)) {
        command.env_remove(name);
    }
    crate::native::keep::group::own(&mut command);
    let ran = crate::model::proc::run(&mut command, None, LIMIT).ok()?;
    let found = parse(&ran.stdout);
    if found.is_none() {
        tracing::warn!(
            shell,
            timed_out = ran.timed_out,
            "the shell did not say its variables"
        );
    }
    found
}

/// `env`'s lines after the mark; a value that has line breaks takes the lines that follow it.
fn parse(text: &str) -> Option<Vec<(OsString, OsString)>> {
    let (_, text) = text.split_once(&format!("\n{MARK}\n"))?;
    let mut all: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let named = line.split_once('=').filter(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        match (named, all.last_mut()) {
            (Some((name, value)), _) => all.push((name.to_owned(), value.to_owned())),
            (None, Some((_, value))) => {
                value.push('\n');
                value.push_str(line);
            }
            (None, None) => {}
        }
    }
    let mine = |name: &str| ["SHLVL", "PWD", "OLDPWD", "_"].contains(&name);
    let all: Vec<(OsString, OsString)> = all
        .into_iter()
        .filter(|(name, _)| !mine(name))
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
    all.iter()
        .any(|(name, _)| name == OsStr::new("PATH"))
        .then_some(all)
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

    #[test]
    fn what_a_start_up_file_prints_is_not_a_variable() {
        let said = format!("hello A=1\n\n{MARK}\nPATH=/a:/b\nTWO=x\ny z\nSHLVL=2\n");
        let env = parse(&said).unwrap();
        assert_eq!(
            env,
            [("PATH", "/a:/b"), ("TWO", "x\ny z")].map(|(k, v)| (k.into(), v.into()))
        );
        assert_eq!(parse("PATH=/a\n"), None);
    }
}
