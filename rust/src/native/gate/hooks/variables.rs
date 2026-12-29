//! The variables that a hook leaves for the commands after it, as Claude Code has it: lines of shell in
//! a file whose name the hook is given.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::model::proc;
use crate::native::keep::group;
use crate::native::shell_env::{self, MARK, parse};
use crate::native::tools::shell::ShellEnv;

const LIMIT: Duration = Duration::from_secs(10);

/// Those that `file` sets or changes, as a shell reads it.
pub(super) async fn left_in(file: &Path, env: &ShellEnv) -> Vec<(OsString, OsString)> {
    if !tokio::fs::metadata(file)
        .await
        .is_ok_and(|file| file.len() > 0)
    {
        return vec![];
    }
    let env = shell_env::wait(env).await;
    let script = format!(". \"$1\" >/dev/null 2>&1; echo; echo {MARK}; env");
    let args = ["-c".into(), script.into(), "env".into(), file.into()];
    let mut command = shell_env::command(shell_env::bash(), &args);
    if let Some(env) = env {
        command.env_clear().envs(env.iter().cloned());
    }
    group::own(&mut command);
    let ran = proc::awaited(command, None, LIMIT).await;
    let ran =
        ran.inspect_err(|error| tracing::warn!(%error, "the variables of hooks are not read"));
    let all = ran
        .ok()
        .and_then(|ran| parse(&ran.stdout))
        .unwrap_or_default();
    let known = env.map_or(&[][..], Vec::as_slice);
    all.into_iter().filter(|one| !known.contains(one)).collect()
}
