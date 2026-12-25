//! `cdeck use` and `cdeck pin` (Node's account-commands.js).

use crate::model::active::{AUTO_ACCOUNT, DEFAULT_ACCOUNT};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::kill_switch;
use crate::model::paths::canonical_config_dir;
use serde_json::{Value, json};

use crate::model::api::query_value;

use super::{connect, home, text};
use crate::model::view::{self, Row};

/// How a name is said in a sentence.
fn describe(account: &str) -> String {
    match account {
        DEFAULT_ACCOUNT => "your default login".to_owned(),
        AUTO_ACCOUNT => {
            "the Anthropic profile the router ranks first when a session starts".to_owned()
        }
        other => format!("\"{other}\""),
    }
}

/// How a name is said in a title.
fn title_of(account: &str) -> String {
    match account {
        DEFAULT_ACCOUNT => "your default login".to_owned(),
        AUTO_ACCOUNT => "auto (the account the router ranks first)".to_owned(),
        other => other.to_owned(),
    }
}

/// `since` as a person reads it ("Dec 20, 2026, 2:34 PM", local time).
fn since_text(iso: &str) -> Option<String> {
    let when = chrono::DateTime::parse_from_rfc3339(iso).ok()?;
    Some(
        when.with_timezone(&chrono::Local)
            .format("%b %-d, %Y, %-I:%M %p")
            .to_string(),
    )
}

/// The word that takes the setting back.
const USUAL: &str = "usual";

/// `cdeck use [account]`: show or set the account every new claude starts on.
pub fn use_command(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.args.len() > 1 {
        return Err(CliError::usage("`cdeck use` takes one account."));
    }
    let client = connect(env)?;
    if let Some(harness) = parsed.value("harness") {
        return run_on(&client, parsed, harness);
    }
    let Some(name) = parsed.arg(0) else {
        let state = client.get("use")?;
        if parsed.flag("json") {
            cli::print_json(&state);
            return Ok(exit::OK);
        }
        return show_overview(&client, &state, env);
    };
    let next = client.post("use", &json!({ "name": name }))?;
    if parsed.flag("json") {
        cli::print_json(&next);
        return Ok(exit::OK);
    }
    let account = text(&next, "active");
    cli::success(&format!(
        "New Claude Code sessions start on {}.",
        describe(account)
    ));
    cli::info(
        "  Running sessions keep the account they started on. To carry one over, leave it and run `claude -c`.",
    );
    if kill_switch::is_off(&home(env)?) {
        cli::warn("  cdeck is off: plain `claude` starts on your default login until `cdeck on`.");
        return Ok(exit::OK);
    }
    if client
        .get(&format!("profiles/{}", query_value(account)))
        .ok()
        .and_then(|p| p.pointer("/share/history").cloned())
        == Some(Value::Bool(false))
    {
        cli::warn(&format!(
            "\"{account}\" does not share history, so sessions from other accounts cannot be resumed there."
        ));
    }
    if next.pointer("/shims/installed") != Some(&Value::Bool(true)) {
        cli::info("  `cdeck setup shims` makes plain `claude` and editors follow this.");
    }
    Ok(exit::OK)
}

/// `cdeck use [account] --harness <name|usual>`: what sessions on an account run on. Which
/// account new sessions start on stays as it is.
fn run_on(client: &Client, parsed: &Parsed, harness: &str) -> Outcome {
    let state = client.get("use")?;
    let active = text(&state, "active");
    let name = parsed.arg(0).unwrap_or(active);
    if [AUTO_ACCOUNT, DEFAULT_ACCOUNT].contains(&name) {
        return Err(CliError::usage(format!(
            "A harness is set for an account you added, and {} is none.",
            title_of(name)
        ))
        .with_hint(format!(
            "Name one: cdeck use <account> --harness {harness}. For one session: cdeck {name} --on {harness}"
        )));
    }
    let done = client.run_on(name, (harness != USUAL).then_some(harness))?;
    if parsed.flag("json") {
        cli::print_json(&done);
        return Ok(exit::OK);
    }
    cli::success(&match done.get("harness").and_then(Value::as_str) {
        Some(harness) => format!("Sessions that cdeck starts on {name} run on {harness}."),
        None => format!("Sessions that cdeck starts on {name} run on what is usual for it."),
    });
    cli::info("  Open ones stay where they are; `cdeck move <session> --on <harness>` moves one.");
    Ok(exit::OK)
}

/// `cdeck use` with no account: where new sessions start, then the router,
/// sync, the shims and the pins, each with the command that changes it.
fn show_overview(client: &Client, state: &Value, env: &Env) -> Outcome {
    if kill_switch::is_off(&home(env)?) {
        view::print(
            Some("cdeck is off: every claude starts on your default login"),
            &[],
            &[],
            Some("`cdeck on` puts cdeck back as it was."),
        );
        return Ok(exit::OK);
    }
    let router = client.get("router").ok();
    let sync = client.get("sync").ok();
    let mut rows = Vec::new();
    if let Some(since) = state
        .get("since")
        .and_then(Value::as_str)
        .and_then(since_text)
    {
        rows.push(Row::new("since", since, None));
    }
    if let Some(router) = router {
        rows.push(if router.get("enabled") == Some(&Value::Bool(true)) {
            Row::new(
                "router",
                format!("on · {}", text(&router, "anthropic")),
                Some("cdeck router off"),
            )
        } else {
            Row::new("router", "off", Some("cdeck router on"))
        });
    }
    if let Some(sync) = sync {
        rows.push(if sync.get("enabled") == Some(&Value::Bool(true)) {
            let email = text(&sync, "email");
            let who = if email.is_empty() {
                String::new()
            } else {
                format!(" · {email}")
            };
            Row::new("sync", format!("on{who}"), Some("cdeck sync status"))
        } else {
            Row::new("sync", "off", Some("cdeck sync on"))
        });
    }
    let shims = state.get("shims");
    if shims.and_then(|s| s.get("installed")) == Some(&Value::Bool(true)) {
        if shims.and_then(|s| s.get("onPath")) != Some(&Value::Bool(true)) {
            rows.push(Row::new(
                "shims",
                "this terminal finds another claude first",
                Some("open a new terminal"),
            ));
        }
    } else {
        rows.push(Row::new(
            "shims",
            "not installed: only `cdeck` launches follow this",
            Some("cdeck setup shims"),
        ));
    }
    for (dir, account) in state
        .get("pins")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        rows.push(Row::new(
            "pinned",
            format!("{dir} → {}", title_of(account.as_str().unwrap_or_default())),
            None,
        ));
    }
    view::print(
        Some(&format!(
            "New sessions start on {}",
            title_of(text(state, "active"))
        )),
        &rows,
        &[],
        Some("Switch: `cdeck use <account>` · usage: `cdeck usage` · kill switch: `cdeck off`"),
    );
    Ok(exit::OK)
}

/// `cdeck pin [account] [--dir d]`, `cdeck pin --clear`: a folder that keeps
/// its own account whatever `cdeck use` says.
pub fn pin_command(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.args.len() > 1 {
        return Err(CliError::usage("`cdeck pin` takes one account."));
    }
    let cwd = std::env::current_dir()?;
    let raw = parsed
        .value("dir")
        .map_or_else(|| cwd.to_string_lossy().into_owned(), str::to_owned);
    let dir = canonical_config_dir(&raw, &cwd).map_err(|e| CliError::usage(e.to_string()))?;
    let client = connect(env)?;
    let json = parsed.flag("json");
    if parsed.flag("clear") {
        if parsed.arg(0).is_some() {
            return Err(CliError::usage("`cdeck pin --clear` takes no account."));
        }
        let done = client.delete(&format!("pin?dir={}", query_value(&dir)))?;
        if json {
            cli::print_json(&done);
        } else {
            cli::success(&format!(
                "{} follows the active account again.",
                text(&done, "dir")
            ));
        }
        return Ok(exit::OK);
    }
    let Some(name) = parsed.arg(0) else {
        return list_pins(&client, json);
    };
    let done = client.post("pin", &json!({ "name": name, "dir": dir }))?;
    if json {
        cli::print_json(&done);
    } else {
        cli::success(&format!(
            "Claude Code sessions in {} start on {}.",
            text(&done, "dir"),
            describe(text(&done, "account"))
        ));
    }
    Ok(exit::OK)
}

fn list_pins(client: &Client, json: bool) -> Outcome {
    let pins = client
        .get("use")?
        .get("pins")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    if json {
        cli::print_json(&pins);
        return Ok(exit::OK);
    }
    let entries = pins.as_object().cloned().unwrap_or_default();
    if entries.is_empty() {
        cli::info("No folder is pinned.");
    }
    for (path, account) in &entries {
        cli::info(&format!(
            "{path} → {}",
            describe(account.as_str().unwrap_or_default())
        ));
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn accounts_are_named_as_node_names_them() {
        assert_eq!(describe("claude"), "your default login");
        assert_eq!(describe("work"), "\"work\"");
        assert_eq!(
            title_of("auto"),
            "auto (the account the router ranks first)"
        );
        assert_eq!(title_of("work"), "work");
    }

    #[test]
    fn since_reads_as_a_local_date_and_time() {
        let said = since_text("2026-12-20T09:04:00.000Z").unwrap();
        assert!(
            said.starts_with("Dec 20, 2026, ") || said.starts_with("Dec 19, 2026, "),
            "{said}"
        );
        assert!(said.ends_with("AM") || said.ends_with("PM"));
        assert_eq!(since_text("not a time"), None);
    }

    #[test]
    fn a_relative_folder_is_made_absolute_against_the_working_folder() {
        assert_eq!(
            canonical_config_dir("proj/../x/", Path::new("/work")).unwrap(),
            "/work/x"
        );
    }
}
