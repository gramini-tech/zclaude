//! `zclaude setup shims [--remove]` and the shims' API (command-groups.js
//! `installShimsCommand`, `removeShimsCommand`). Installing and removing run
//! in the CLI process, so they work while the daemon is down; the same work is
//! served on `setup/shims` for the console and the editor extension, with the
//! reply bodies Node's `zclaude api shims` printed.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::launch::claude_bin::shim_dir;
use crate::launch::editors::{EditorResult, Outcome as Editor};
use crate::launch::envs::{Vars, vars_of};
use crate::launch::profiles::write_state;
use crate::launch::shims::{self, Installed, Removed};

fn editors_json(editors: &[EditorResult]) -> Value {
    editors
        .iter()
        .map(|e| json!({ "label": e.label, "path": e.path.to_string_lossy(), "outcome": e.outcome.name() }))
        .collect()
}

fn paths_json(paths: &[std::path::PathBuf]) -> Value {
    paths
        .iter()
        .map(|p| Value::from(p.to_string_lossy()))
        .collect()
}

fn installed_json(done: &Installed) -> Value {
    json!({
        "dir": done.dir.to_string_lossy(),
        "wrapper": done.wrapper.to_string_lossy(),
        "rc": paths_json(&done.rc),
        "userPath": done.user_path,
        "copies": paths_json(&done.copies),
        "editors": editors_json(&done.editors),
    })
}

fn removed_json(done: &Removed) -> Value {
    json!({
        "rc": paths_json(&done.rc),
        "userPath": done.user_path,
        "editors": editors_json(&done.editors),
    })
}

/// What put the shim directory on PATH: a line in each rc file (macOS and Linux), or the user's
/// PATH in the registry (Windows).
fn path_lines(rc: &[std::path::PathBuf], user_path: bool, dir: &std::path::Path) -> Vec<String> {
    let mut lines: Vec<String> = rc
        .iter()
        .map(|path| format!("{} puts them first on PATH", path.display()))
        .collect();
    if user_path {
        lines.push(format!(
            "The user's PATH (HKCU\\Environment) puts {} first",
            dir.display()
        ));
    }
    lines
}

fn status_json(home: &Home, vars: &Vars) -> Value {
    let status = shims::shim_status(home, vars);
    json!({
        "installed": status.installed,
        "dir": status.dir.to_string_lossy(),
        "wrapper": status.wrapper.map(|w| Value::from(w.to_string_lossy())),
        "onPath": status.on_path,
    })
}

fn program() -> Result<std::path::PathBuf, ApiError> {
    std::env::current_exe()
        .map_err(|e| ApiError::internal(format!("cannot tell which zclaude to hand over to: {e}")))
}

/// Shims are on by default and every install puts them back; removing them by
/// hand is recorded as this machine's choice, which only `setup shims` undoes.
fn declined(home: &Home, declined: bool) {
    if let Err(error) = write_state(home, "shimsDeclined", declined.into()) {
        tracing::warn!(%error, "shimsDeclined not recorded");
    }
}

fn install(home: &Home, vars: &Vars) -> Result<Installed, ApiError> {
    let done = shims::install_shims(home, vars, &program()?)?;
    declined(home, false);
    Ok(done)
}

fn remove(home: &Home, vars: &Vars) -> Result<Removed, ApiError> {
    let done = shims::uninstall_shims(home, vars)?;
    declined(home, true);
    Ok(done)
}

/// `GET setup/shims`, `POST setup/shims`, `DELETE setup/shims`.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    if call.segments() != ["setup", "shims"] {
        return None;
    }
    // The caller's environment, never this process's: a test's ctx carries a scratch HOME
    // (21 Dec 2026: ops::switch's tests ran `off` here and took the real PATH line and
    // both editors' wrapper settings off this Mac three times).
    let vars = vars_of(ctx.env);
    let reply = match call.method.as_str() {
        "GET" => Ok(status_json(ctx.home, &vars)),
        "POST" => install(ctx.home, &vars).map(|done| installed_json(&done)),
        "DELETE" => remove(ctx.home, &vars).map(|done| removed_json(&done)),
        other => Err(ApiError::invalid(format!(
            "{other} is not a call on setup/shims"
        ))),
    };
    if reply.is_ok() && call.writes() {
        (ctx.emit)(json!({ "kind": "shims" }));
    }
    Some(reply)
}

/// What happened to each editor's wrapper setting.
fn report_editors(editors: &[EditorResult]) {
    for editor in editors {
        let label = editor.label;
        match editor.outcome {
            Editor::Set => cli::info(&format!(
                "  {label}: new Claude Code sessions follow it now, no reload needed."
            )),
            Editor::Removed => cli::info(&format!(
                "  {label}: Claude Code's process wrapper setting removed."
            )),
            Editor::Foreign => cli::warn(&format!(
                "  {label}: claudeCode.claudeProcessWrapper is set to something else, so it was left alone."
            )),
            Editor::Unchanged => {}
        }
    }
}

/// `zclaude setup shims [--remove] [--json]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let vars = vars_of(env);
    if parsed.arg(1).is_some() {
        return Err(CliError::usage("`zclaude setup` takes one part at a time."));
    }
    if parsed.flag("remove") {
        let done = remove(&home, &vars).map_err(CliError::from)?;
        if parsed.flag("json") {
            cli::print_json(&removed_json(&done));
            return Ok(cli::exit::OK);
        }
        cli::success("Shims removed; plain `claude` is Claude Code's own again in new terminals.");
        cli::info("  Updates leave them out from now on; `zclaude setup shims` puts them back.");
        for path in &done.rc {
            cli::info(&format!("  Took the PATH line out of {}.", path.display()));
        }
        if done.user_path {
            cli::info(&format!(
                "  Took {} off the user's PATH (the registry).",
                shim_dir(&home).display()
            ));
        }
        report_editors(&done.editors);
        return Ok(cli::exit::OK);
    }
    let done = install(&home, &vars).map_err(CliError::from)?;
    if parsed.flag("json") {
        cli::print_json(&installed_json(&done));
        return Ok(cli::exit::OK);
    }
    cli::success(&format!("Shims written to {}.", done.dir.display()));
    let on_path = path_lines(&done.rc, done.user_path, &done.dir);
    for line in &on_path {
        cli::info(&format!("  {line}; open a new terminal to pick it up."));
    }
    if on_path.is_empty() {
        cli::warn(&format!(
            "No ~/.zshrc or ~/.bashrc was found. Put {} first on PATH yourself for plain `claude`.",
            done.dir.display()
        ));
    }
    for copy in &done.copies {
        cli::warn(&format!(
            "  {} is a copy, not a link: {} is on another volume than zclaude.exe.",
            copy.display(),
            done.dir.display()
        ));
    }
    report_editors(&done.editors);
    Ok(cli::exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn the_reply_bodies_have_nodes_keys() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        let vars: Vars = [("HOME".to_owned(), dir.path().to_string_lossy().into_owned())]
            .into_iter()
            .collect();
        let keys = |v: &Value| {
            v.as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert_eq!(
            keys(&status_json(&home, &vars)),
            ["installed", "dir", "wrapper", "onPath"]
        );
        let done = shims::install_shims(&home, &vars, std::path::Path::new("/z/zclaude")).unwrap();
        assert_eq!(
            keys(&installed_json(&done)),
            ["dir", "wrapper", "rc", "userPath", "copies", "editors"]
        );
        assert_eq!(
            installed_json(&done).get("userPath"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            status_json(&home, &vars).get("installed"),
            Some(&Value::Bool(true))
        );
        let gone = shims::uninstall_shims(&home, &vars).unwrap();
        assert_eq!(keys(&removed_json(&gone)), ["rc", "userPath", "editors"]);
        assert_eq!(status_json(&home, &vars).get("wrapper"), Some(&Value::Null));
    }

    #[test]
    fn other_paths_and_other_verbs_are_not_this_areas() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let emit = |_: Value| {};
        let env = Env::default();
        let ctx = Ctx {
            home: &home,
            env: &env,
            emit: &emit,
        };
        assert!(api(&ctx, &Call::new("GET", "profiles", Value::Null)).is_none());
        let reply = api(&ctx, &Call::new("PUT", "setup/shims", Value::Null)).unwrap();
        assert!(reply.is_err());
    }
}
