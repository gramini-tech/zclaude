//! `account remove` and `account rename`: the questions the command line asks
//! before the daemon takes a profile away, and what it says after.

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::{Value, json};

use crate::accounts::client;

/// `zclaude account remove <name> [--yes] [--force]`.
pub fn remove(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let mut name = parsed.arg(1).unwrap_or_default().to_owned();
    if name.is_empty() {
        let rows = client.get("profiles")?;
        let profiles: Vec<&Value> = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row.get("builtin") != Some(&Value::Bool(true)))
            .collect();
        if profiles.is_empty() {
            cli::info("There are no profiles to remove.");
            return Ok(exit::OK);
        }
        if !crate::accounts::prompt::interactive() {
            return Err(CliError::usage("Which profile?")
                .with_hint("Example: zclaude account remove work --yes"));
        }
        let options: Vec<(String, String)> = profiles
            .iter()
            .map(|row| {
                (
                    format!(
                        "{}  ({} · {})",
                        client::text(row, "name"),
                        client::text(row, "provider"),
                        client::text(row, "account")
                    ),
                    client::text(row, "name"),
                )
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = options
            .iter()
            .map(|(l, v)| (l.as_str(), v.as_str()))
            .collect();
        name = crate::accounts::prompt::choose(
            "Remove which profile?",
            &borrowed,
            borrowed.first().map_or("", |(_, v)| *v),
        )?;
    }
    let record = client::profile(&client, &name, None)?;
    confirm_removal(parsed, &record, &name)?;
    let body = json!({ "force": parsed.flag("force") });
    let done = client::delete_with(&client, &format!("profiles/{name}"), &body)?;
    match record.get("provider").and_then(Value::as_str) {
        Some("zai") => {
            let from: Vec<&str> = done
                .get("removedKeyFrom")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !from.is_empty() {
                cli::info(&format!("Removed the Z.ai key from: {}.", from.join(", ")));
            }
            cli::info(&format!(
                "The key still exists on your Z.ai account; revoke it at {} if you no longer need it.",
                crate::accounts::zai::CONSOLE_KEYS_URL
            ));
        }
        _ => {
            if done.get("removedLogin") == Some(&Value::Bool(true)) {
                cli::info(&format!(
                    "Removed the Claude Code login ({}).",
                    client::text(&done, "service")
                ));
            }
        }
    }
    let root = client::text(&done, "root");
    if root.is_empty() {
        cli::success(&format!("Removed \"{name}\"."));
    } else {
        cli::success(&format!("Removed \"{name}\" and {root}."));
    }
    Ok(exit::OK)
}

/// Asked before a profile goes: what it takes with it, defaulting to no.
fn confirm_removal(parsed: &Parsed, record: &Value, name: &str) -> Result<(), CliError> {
    if parsed.flag("yes") {
        return Ok(());
    }
    if !crate::accounts::prompt::interactive() {
        return Err(
            CliError::usage("Removing a profile without a terminal needs --yes.")
                .with_hint(format!("Example: zclaude account remove {name} --yes")),
        );
    }
    let question = match record.get("provider").and_then(Value::as_str) {
        Some("vllm") => format!(
            "Remove \"{name}\"? The router stops sending work to {}; the server itself is not touched.",
            client::text(record, "url")
        ),
        Some("zai") => format!(
            "Remove \"{name}\"? This deletes its stored Z.ai key, settings and transcripts ({}). Anything it shares with ~/.claude stays.",
            parent(&client::text(record, "dir"))
        ),
        _ => format!(
            "Remove \"{name}\"? This deletes its login, settings and transcripts kept in the profile ({}). Anything it shares with ~/.claude stays.",
            parent(&client::text(record, "dir"))
        ),
    };
    let take = format!("Yes, remove \"{name}\"");
    let answer = crate::accounts::prompt::choose(
        &question,
        &[("No, keep it", "keep"), (take.as_str(), "remove")],
        "keep",
    )?;
    if answer != "remove" {
        return Err(CliError::new(exit::INTERRUPTED, "Nothing was removed."));
    }
    Ok(())
}

fn parent(dir: &str) -> String {
    std::path::Path::new(dir)
        .parent()
        .map_or_else(|| dir.to_owned(), |p| p.display().to_string())
}

/// `zclaude account share <name> <all|config|history|none>`: what the profile
/// borrows from the main setup. Privacy on starts private settings as a copy of
/// the main ones and private history empty; privacy off keeps the private items
/// under the profile's `private-archive`.
pub fn share(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let choice = parsed.arg(2).unwrap_or_default();
    let Some(to) = crate::accounts::cmd_add::parse_share(Some(choice))? else {
        return Err(
            CliError::usage("--share does not accept that; name what to share.").with_hint(
                "Example: zclaude account share work config (all, config, history or none)",
            ),
        );
    };
    let client = client::connect(env)?;
    client::profile(&client, name, None)?;
    let done = client.patch(
        &format!("profiles/{name}"),
        &json!({ "share": { "config": to.0, "history": to.1 } }),
    )?;
    let change = done.get("share").cloned().unwrap_or(Value::Null);
    let made: Vec<String> = change
        .get("madePrivate")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some(format!(
                        "{} ({})",
                        pair.first()?.as_str()?,
                        pair.get(1)?.as_str()?
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if !made.is_empty() {
        cli::success(&format!(
            "\"{name}\" now keeps {} private.",
            made.join(", ")
        ));
        cli::info(
            "  Hooks and permissions carry on working: its private settings started as a copy of your main setup's.",
        );
    } else if let Some(archived) = change.get("archived").filter(|a| a.is_object()) {
        let items: Vec<&str> = archived
            .get("items")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        cli::success(&format!(
            "\"{name}\" shares {} again.",
            crate::accounts::list::describe_share(to)
        ));
        cli::info(&format!(
            "  Its own {} were kept unmerged at {}; nothing private was folded into your main setup.",
            items.join(", "),
            client::text(archived, "dir")
        ));
    } else {
        cli::success(&format!(
            "\"{name}\" now shares {}.",
            crate::accounts::list::describe_share(to)
        ));
    }
    report_links(&change);
    Ok(exit::OK)
}

/// What relinking had to work around.
fn report_links(change: &Value) {
    let list = |key: &str| -> Vec<String> {
        change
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
    let adopted = list("adopted");
    if !adopted.is_empty() {
        cli::info(&format!(
            "  Now shares {}; what the profile had there was merged in.",
            adopted.join(", ")
        ));
    }
    for kept in list("kept") {
        cli::warn(&format!(
            "  Files that differ from the shared copy were kept at {kept}."
        ));
    }
    let occupied = list("occupied");
    if !occupied.is_empty() {
        cli::warn(&format!(
            "  {} exist inside the profile as real files, so they are not shared.",
            occupied.join(", ")
        ));
    }
}

/// `zclaude account rename <from> <to>`. Its directory keeps the path it was
/// created with, because Claude Code names the profile's Keychain item after it.
pub fn rename(parsed: &Parsed, env: &Env) -> Outcome {
    let from = parsed.arg(1).unwrap_or_default();
    let to = parsed.arg(2).unwrap_or_default();
    if from.is_empty() || to.is_empty() {
        return Err(
            CliError::usage("Rename needs the current name and the new one.")
                .with_hint("Example: zclaude account rename work acme"),
        );
    }
    let client = client::connect(env)?;
    client::profile(&client, from, None)?;
    let done = client.patch(&format!("profiles/{from}"), &json!({ "to": to }))?;
    let local = done.get("local") == Some(&Value::Bool(true));
    if done.get("renamed") != Some(&Value::Bool(true)) {
        cli::info(&format!("\"{from}\" already has that name."));
        return Ok(exit::OK);
    }
    let new = client::text(&done, "to");
    cli::success(&if local {
        format!("\"{from}\" is now \"{new}\".")
    } else {
        format!("\"{from}\" is now \"{new}\". Its login and directory are unchanged.")
    });
    let routes: Vec<&str> = done
        .get("routes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !routes.is_empty() {
        cli::warn(&format!(
            "The router's {} still name \"{from}\". Point them at \"{new}\" with `zclaude router route`.",
            routes.join(", ")
        ));
    }
    Ok(exit::OK)
}
