//! `account list`, `show`, `best` and `check`: the command line asks the daemon
//! and prints, nothing more. The shell's own facts (`check`'s environment
//! problems) are the one thing read here, because only this process's shell has them.

use crate::model::cli::{self, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::{Value, json};

use crate::accounts::client;

/// `zclaude account list [--json]`.
pub fn list(parsed: &Parsed, env: &Env) -> Outcome {
    let rows = client::connect(env)?.get("profiles")?;
    if parsed.flag("usage") {
        cli::info("`account list --usage` moved: `zclaude usage` prints the table.");
    }
    if parsed.flag("json") {
        cli::print_json(&rows);
    } else {
        crate::accounts::list::print_json(rows.as_array().unwrap_or(&Vec::new()));
    }
    Ok(exit::OK)
}

/// `zclaude account show <name> [--json]`.
pub fn show(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let payload = client::profile(&client::connect(env)?, name, None)?;
    if parsed.flag("json") {
        cli::print_json(&payload);
    } else {
        crate::accounts::show::print(&payload);
    }
    Ok(exit::OK)
}

/// `zclaude account best [--class c]`: which account Auto would start a session on.
pub fn best(parsed: &Parsed, env: &Env) -> Outcome {
    let klass = parsed.value("class").unwrap_or("opus");
    let payload = client::connect(env)?.get(&format!("best?class={klass}"))?;
    if parsed.flag("json") {
        cli::print_json(&payload);
        return Ok(exit::OK);
    }
    let target = payload.get("profile").and_then(Value::as_str);
    let reason = client::text(&payload, "reason");
    match target {
        Some(target) => cli::info(&format!("{target}: {reason}.")),
        None => cli::info(&format!("Nothing can take {klass} work: {reason}.")),
    }
    Ok(exit::OK)
}

/// Machine-wide policy files for this platform.
#[must_use]
pub fn managed_settings_paths() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["/Library/Application Support/ClaudeCode/managed-settings.json"]
    } else if cfg!(windows) {
        &["C:\\ProgramData\\ClaudeCode\\managed-settings.json"]
    } else {
        &["/etc/claude-code/managed-settings.json"]
    }
}

/// What is wrong with this shell for signing in (the `check`'s environment part).
#[must_use]
pub fn environment_problems(env: &Env) -> Vec<Value> {
    let mut problems = Vec::new();
    if let Some(pinned) = env.pick("CLAUDE_CONFIG_DIR") {
        problems.push(json!({
            "what": format!("This shell exports CLAUDE_CONFIG_DIR={pinned}"),
            "fix": "Your default Claude Code login is unreachable from here. Unset it, or use `zclaude account shell` instead of a pinned shell.",
        }));
    }
    let inherited = crate::accounts::claude_bin::overriding_auth_vars(env);
    if !inherited.is_empty() {
        problems.push(json!({
            "what": format!("{} is set in this shell", inherited.join(", ")),
            "fix": "Those override an account login for every profile. Unset them unless you meant to use an API key.",
        }));
    }
    for path in managed_settings_paths() {
        if std::path::Path::new(path).exists() {
            problems.push(json!({
                "what": format!("Managed settings are in force ({path})"),
                "fix": "These are machine-wide policy and apply to every profile, including personal ones. No profile can opt out.",
            }));
        }
    }
    problems
}

/// `zclaude account check [--fix]`: what is wrong with the profiles and the shell.
pub fn check(parsed: &Parsed, env: &Env) -> Outcome {
    let fix = parsed.flag("fix");
    let body = json!({ "environment": environment_problems(env), "fix": fix });
    let answered = client::connect(env)?.post("profiles/*/check", &body)?;
    if fix {
        for left in answered
            .get("left")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let items: Vec<&str> = left
                .get("items")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            cli::warn(&format!(
                "{}: {} hold local copies, so they were left alone.",
                client::text(left, "name"),
                items.join(", ")
            ));
        }
        cli::info("Relinked what could be relinked.");
    }
    let problems = answered
        .get("problems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let count = answered
        .get("profiles")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if problems.is_empty() {
        cli::success(&format!(
            "Checked {count} profile{}. Nothing looks wrong.",
            if count == 1 { "" } else { "s" }
        ));
        return Ok(exit::OK);
    }
    for problem in &problems {
        cli::warn(&client::text(problem, "what"));
        if let Some(how) = problem.get("fix").and_then(Value::as_str) {
            cli::info(&format!("  {how}"));
        }
    }
    Ok(exit::OK)
}
