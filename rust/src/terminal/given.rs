//! What a terminal is opened for, and the program that is started in it for that.

use std::ffi::OsString;

use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};

use crate::model::env::Env;
use crate::native::shell_env;
use crate::wire::made::Facts;

/// What the daemon says on the standard input: none of it is in a variable or an argument, where other
/// programs could read it.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Given {
    pub daemon: String,
    pub ticket: String,
    pub folder: String,
    pub by: String,
    pub cols: u32,
    pub rows: u32,
    /// What it is for, where that is no shell of the person's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Asked>,
    #[serde(default)]
    pub session: String,
    /// A shell with administrator rights.
    #[serde(default)]
    pub is_root: bool,
}

/// A command, which its session hears the end of.
#[derive(Clone, Serialize, Deserialize)]
pub struct Asked {
    pub command: String,
    /// The question that asked for it; none where the person wants it themselves.
    pub id: String,
}

impl Asked {
    #[must_use]
    pub const fn by_the_person(command: String) -> Self {
        Self {
            command,
            id: String::new(),
        }
    }
}

/// What the programs of a terminal find out about it.
const IS: [(&str, &str); 2] = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];

/// What is started: the person's shell as they have it at a sign-in, or a command in the shell that an
/// agent writes for.
pub(super) fn argv(given: &Given, env: &Env) -> Vec<String> {
    match &given.asked {
        Some(asked) => {
            let bash = shell_env::bash().to_string_lossy().into_owned();
            let options = ["-o", "pipefail", "-c"].map(str::to_owned);
            let text = with_sudo(&asked.command);
            [bash].into_iter().chain(options).chain([text]).collect()
        }
        None if cfg!(windows) => vec!["powershell.exe".to_owned(), "-NoLogo".to_owned()],
        None => vec![shell_env::shell_of(env), "-l".to_owned()],
    }
}

/// The command, in which `sudo` is the system's own whatever lies on the `PATH` before it.
#[cfg(unix)]
fn with_sudo(command: &str) -> String {
    format!("sudo() {{ {} \"$@\"; }}\n{command}", super::within::SUDO)
}

/// It has the rights already, so there `sudo` only runs what follows it.
#[cfg(windows)]
fn with_sudo(command: &str) -> String {
    let sudo = "while [[ ${1-} == -* ]]; do shift; done; env -- \"$@\"";
    format!("sudo() {{ {sudo}; }}\n{command}")
}

/// The variables of what runs there. A command gets the ones that the agent's other commands have.
pub(super) async fn variables(given: &Given, env: &Env) -> Vec<(OsString, OsString)> {
    let mut all = match &given.asked {
        Some(_) => shell_env::whole(env).await,
        None => shell_env::own(),
    };
    all.extend(IS.map(|(name, value)| (name.into(), value.into())));
    let says_letters = |name: &OsString| name == "LANG" || name == "LC_ALL" || name == "LC_CTYPE";
    if !all.iter().any(|(name, _)| says_letters(name)) {
        let letters = if cfg!(target_os = "macos") {
            "UTF-8"
        } else {
            "C.UTF-8"
        };
        all.push(("LC_CTYPE".into(), letters.into()));
    }
    all
}

/// `command` in `folder` with these variables and no others.
pub(super) fn dressed(
    mut command: CommandBuilder,
    folder: &str,
    variables: Vec<(OsString, OsString)>,
) -> CommandBuilder {
    command.cwd(folder);
    command.env_clear();
    for (name, value) in variables {
        command.env(name, value);
    }
    command
}

pub(super) fn facts(given: &Given) -> Facts {
    let asked = given.asked.clone();
    let (command, ask) = asked.map(|asked| (asked.command, asked.id)).unzip();
    Facts {
        folder: given.folder.clone(),
        session: given.session.clone(),
        command: command.unwrap_or_default(),
        ask: ask.unwrap_or_default(),
        by: given.by.clone(),
        since_ms: crate::model::time::now_ms().unsigned_abs(),
        ..Facts::default()
    }
}
