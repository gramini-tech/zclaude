//! Finding and running the claude binary for a sign-in, a sign-out or a status
//! question, with the profile's config directory in its environment. The launcher
//! has the same search; at the fold it lives in one place.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::model::cli::{CliError, exit};
use crate::model::env::Env;
use serde_json::Value;

const INSTALL_HINT: &str = "Install Claude Code first:\n  curl -fsSL https://claude.ai/install.sh | bash\n  or: npm install -g @anthropic-ai/claude-code\nIf it is installed somewhere unusual, set ZCLAUDE_CLAUDE_BIN=/path/to/claude.";

/// Variables that would quietly repoint or override a profile's login; removed from every child.
pub const HIJACK_KEYS: [&str; 3] = [
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "ANTHROPIC_CONFIG_DIR",
    "ANTHROPIC_PROFILE",
];

/// Variables the user may have set deliberately. They override a subscription
/// login, so they are reported, never dropped in silence.
pub const OVERRIDING_AUTH_KEYS: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// Which overriding variables are present in an environment.
#[must_use]
pub fn overriding_auth_vars(env: &Env) -> Vec<&'static str> {
    OVERRIDING_AUTH_KEYS
        .iter()
        .copied()
        .filter(|key| env.pick(key).is_some())
        .collect()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// zclaude's shim directory, which is never searched: a shim found here would start zclaude again.
fn shim_dir(env: &Env) -> PathBuf {
    let home = match env.pick("ZCLAUDE_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(env.pick("HOME").unwrap_or_default()).join(".zclaude"),
    };
    crate::accounts::paths::canon(&home.join("shims").to_string_lossy()).into()
}

/// Absolute path to the real claude, or `None`.
#[must_use]
pub fn find(env: &Env) -> Option<PathBuf> {
    if let Some(override_path) = env.pick("ZCLAUDE_CLAUDE_BIN") {
        let path = PathBuf::from(override_path);
        return is_executable_file(&path).then_some(path);
    }
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let shims = shim_dir(env);
    let path_entries: Vec<PathBuf> = env
        .get("PATH")
        .or_else(|| env.get("Path"))
        .unwrap_or_default()
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .filter(|entry| crate::accounts::paths::canon(&entry.to_string_lossy()) != shims)
        .collect();
    let home = PathBuf::from(env.pick("HOME").unwrap_or_default());
    let fallbacks = [
        home.join(".local").join("bin"),
        home.join(".claude").join("local"),
        home.join(".claude")
            .join("local")
            .join("node_modules")
            .join(".bin"),
        home.join(".npm-global").join("bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    path_entries
        .into_iter()
        .chain(fallbacks)
        .map(|dir| dir.join(name))
        .find(|path| is_executable_file(path))
}

/// The binary, or Node's "claude was not found" failure (exit 3).
pub fn require(env: &Env) -> Result<PathBuf, CliError> {
    find(env).ok_or_else(|| {
        CliError::new(
            exit::NO_CLAUDE,
            "The `claude` command was not found on this machine.",
        )
        .with_hint(INSTALL_HINT)
    })
}

/// A command for a profile: the same environment plus its config directory,
/// applied last so a profile's own env lines cannot point it somewhere else.
#[must_use]
pub fn profile_command(bin: &Path, config_dir: &str, extra: &[(&str, &str)]) -> Command {
    let mut command = Command::new(bin);
    for key in HIJACK_KEYS {
        command.env_remove(key);
    }
    for (key, value) in extra {
        command.env(key, value);
    }
    command.env(
        "CLAUDE_CONFIG_DIR",
        crate::accounts::paths::canon(config_dir),
    );
    command
}

/// Run a child with inherited stdio and answer its exit code. The terminal
/// delivers SIGINT to the whole foreground process group, so the child handles
/// a Ctrl-C itself; the parent cannot stand between without unsafe code, so a
/// Ctrl-C during a sign-in ends it where it stands (the login is untouched).
pub fn run(command: &mut Command) -> Result<i32, CliError> {
    let status = command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    match status {
        Ok(status) => Ok(code_of(status)),
        Err(error) => Err(CliError::new(
            exit::NO_CLAUDE,
            format!("Could not start claude: {error}"),
        )),
    }
}

fn code_of(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

/// What `claude auth status --json` says about a config directory, or `None`
/// when it could not say within 20 s.
#[must_use]
pub fn auth_status(bin: &Path, config_dir: &str) -> Option<Value> {
    let bin = bin.to_path_buf();
    let dir = config_dir.to_owned();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let output = profile_command(&bin, &dir, &[])
            .args(["auth", "status", "--json"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success());
        let _ = send.send(output);
    });
    match receive.recv_timeout(Duration::from_secs(20)) {
        Ok(Some(output)) => serde_json::from_slice(&output.stdout).ok(),
        _ => None,
    }
}
