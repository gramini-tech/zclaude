//! `account shell` and `account env`: a shell pinned to a profile. Everything
//! started from it inherits the profile, including editors, so both say so.

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::json;
use std::io::Write as _;

use crate::accounts::client;

const SHELL_WARNING: &str = "Everything started from this shell inherits the profile, including editors.\nLaunching `code .` here would move the VS Code extension onto this profile's login.";

/// What a launch had to work around, as the command line says it.
pub fn report_preparation(prepared: &serde_json::Value, name: &str) {
    use serde_json::Value;
    let list = |key: &str| -> Vec<String> {
        prepared
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    if prepared.get("recreated") == Some(&Value::Bool(true)) {
        cli::warn(&format!(
            "{name}: its directory was missing and has been recreated. Claude Code keys credentials by that path, so an earlier login for it may still apply; run `zclaude account login {name}` if it is signed out."
        ));
    }
    let occupied = list("occupied");
    if !occupied.is_empty() {
        cli::warn(&format!(
            "{name}: {} exist inside the profile as real files, so they are not shared.",
            occupied.join(", ")
        ));
    }
    let adopted = list("adopted");
    if !adopted.is_empty() {
        cli::info(&format!(
            "{name}: now shares {}; what the profile had there was merged in.",
            adopted.join(", ")
        ));
    }
    for kept in list("kept") {
        cli::warn(&format!(
            "{name}: files that differ from the shared copy were kept at {kept}."
        ));
    }
    let detached = list("detached");
    if !detached.is_empty() {
        cli::warn(&format!(
            "{name}: {} stopped being shared. Run `zclaude account check`.",
            detached.join(", ")
        ));
    }
    let folded = list("folded");
    if !folded.is_empty() {
        cli::info(&format!(
            "{name}: settings changed in this profile now apply everywhere ({}).",
            folded.join(", ")
        ));
    }
    if let Some(error) = prepared.get("settingsError").and_then(Value::as_str) {
        cli::warn(&format!("{name}: {error}"));
    }
}

/// The directory and the name of the profile the daemon prepared.
fn prepare(client: &crate::model::api::Client, name: &str) -> Result<serde_json::Value, CliError> {
    Ok(client.post(&format!("profiles/{name}/prepare"), &json!({}))?)
}

/// `zclaude account shell <name>`: start `$SHELL` pinned to the profile.
pub fn shell(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let client = client::connect(env)?;
    client::profile(&client, name, Some("run a session"))?;
    if !crate::accounts::prompt::interactive() {
        return Err(CliError::usage(
            "`zclaude account shell` needs an interactive terminal.",
        ));
    }
    let prepared = prepare(&client, name)?;
    report_preparation(&prepared, name);
    let shell = env.pick("SHELL").map_or_else(
        || {
            if cfg!(windows) {
                "powershell.exe".into()
            } else {
                "/bin/sh".into()
            }
        },
        str::to_owned,
    );
    cli::info(&format!(
        "Starting {shell} pinned to \"{name}\". Type exit to come back."
    ));
    cli::warn(SHELL_WARNING);
    let mut command = crate::accounts::claude_bin::profile_command(
        std::path::Path::new(&shell),
        &client::text(&prepared, "configDir"),
        &[("ZCLAUDE_PROFILE", name)],
    );
    let code = crate::accounts::claude_bin::run(&mut command)?;
    cli::info(&format!("Left the \"{name}\" shell."));
    Ok(code)
}

/// `zclaude account env <name>`: the lines a shell would evaluate. PowerShell is
/// the one that matters: `export` is a syntax error there.
pub fn env_lines(config_dir: &str, name: &str, powershell: bool) -> Vec<String> {
    [("CLAUDE_CONFIG_DIR", config_dir), ("ZCLAUDE_PROFILE", name)]
        .into_iter()
        .map(|(key, value)| {
            if powershell {
                format!("$env:{key} = \"{}\"", quote_json(value))
            } else {
                format!("export {key}=\"{}\"", quote_json(value))
            }
        })
        .collect()
}

/// JSON's spelling of a string, for a shell to evaluate.
fn quote_json(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `zclaude account env <name>`.
pub fn env_command(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let client = client::connect(env)?;
    client::profile(&client, name, Some("run a session"))?;
    let prepared = prepare(&client, name)?;
    report_preparation(&prepared, name);
    let commented: Vec<String> = SHELL_WARNING
        .split('\n')
        .map(|line| format!("# {line}"))
        .collect();
    // Node writes this warning to stderr without a prefix.
    let _ = writeln!(
        std::io::stderr(),
        "{}\n# Prefer: zclaude account shell {name}",
        commented.join("\n")
    );
    let shell_name = env.get("SHELL").unwrap_or_default();
    let powershell = cfg!(windows)
        && !["bash", "zsh", "sh", "fish"].iter().any(|s| {
            shell_name
                .to_lowercase()
                .trim_end_matches(".exe")
                .ends_with(s)
        });
    for line in env_lines(&client::text(&prepared, "configDir"), name, powershell) {
        cli::out(&line);
    }
    Ok(exit::OK)
}
