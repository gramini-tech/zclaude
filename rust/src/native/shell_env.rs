//! The variables of the person's own shell. A session is often started by the daemon, which the
//! system started: its PATH has none of what their shell adds. The shell is asked once, beside
//! everything else, and commands that start before it answered run with what there is.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

mod bash;
pub use bash::{bash, command};

use super::tools::shell::ShellEnv;
use crate::model::env::Env;

/// Slower than this, a start-up file waits for something it will not get.
const LIMIT: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_mins(1);
const MARK: &str = "cdeck-env-begins";

/// Begin to find out. `path` is that of the terminal the session was opened in, and goes before the
/// shell's: an activated environment, or a container's image, is in it and in no start-up file.
/// `more` is added to them, and wins.
#[must_use]
pub fn find(env: &Env, path: Option<String>, more: Vec<(String, String)>) -> Arc<ShellEnv> {
    let found: Arc<ShellEnv> = Arc::default();
    let (slot, env) = (Arc::clone(&found), env.clone());
    std::thread::spawn(move || {
        let mut all = whole(&env);
        if let Some(first) = path {
            put_before(&mut all, &first);
        }
        all.extend(more.into_iter().map(|(k, v)| (k.into(), v.into())));
        let _ = slot.set(all);
    });
    found
}

/// `first`'s folders, then those of the `PATH` in `all` that it lacks.
fn put_before(all: &mut Vec<(OsString, OsString)>, first: &str) {
    let is_path = |(name, _): &(OsString, OsString)| name.eq_ignore_ascii_case("PATH");
    let mut folders: Vec<PathBuf> = std::env::split_paths(first).collect();
    let rest = all.iter().find(|one| is_path(one));
    for folder in rest
        .iter()
        .flat_map(|(_, path)| std::env::split_paths(path))
    {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    if let Ok(path) = std::env::join_paths(folders) {
        all.retain(|one| !is_path(one));
        all.push(("PATH".into(), path));
    }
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
    #[cfg(unix)]
    fn the_terminal_s_programs_come_before_the_shell_s() {
        let mut all = vec![("PATH".into(), "/usr/bin:/opt/brew/bin:/bin".into())];
        put_before(&mut all, "/venv/bin:/usr/bin:/bin");
        let path = "/venv/bin:/usr/bin:/bin:/opt/brew/bin";
        assert_eq!(all, [("PATH".into(), OsString::from(path))]);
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
