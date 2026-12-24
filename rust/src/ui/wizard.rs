//! The questions the command line asks (Node's ui/wizard.js and
//! ui/profile-wizard.js, ui/menu.js): each builds the prompt Node drew, with
//! its words and choices. The caller runs one with [`ask`] and gets the answer.

use super::input::{Input, Password};
use super::prompt::{Interrupted, View};
use super::select::{Item, Select};
use crate::model::cli::{CliError, exit};

/// Run a prompt on the terminal; Ctrl-C or a closed input is the exit-130 error Node's `guard` made.
pub fn ask<V: View>(view: &mut V) -> Result<V::Answer, CliError> {
    super::prompt::ask(view).map_err(|Interrupted| CliError::new(exit::INTERRUPTED, "Cancelled."))
}

/// A secret typed on the terminal. Refused when the terminal would echo it (raw mode
/// could not be set): the key would end up in the clear and in the scrollback.
pub fn ask_secret(view: &mut Password<'_>, secret: &str) -> Result<String, CliError> {
    if super::prompt::Terminal::refuses_raw() {
        return Err(CliError::new(
            exit::INTERRUPTED,
            format!("{secret} cannot be typed without echo here."),
        )
        .with_hint("Run this in a terminal that allows raw mode, or pipe the value in."));
    }
    ask(view)
}

/// A question with named answers, asked on the terminal; the answer is the chosen value.
pub fn choose(message: &str, choices: &[(&str, &str)], default: &str) -> Result<String, CliError> {
    ask(&mut confirm_choice(message, choices, default))
}

/// A select whose list starts on its default.
fn select(message: &str, items: Vec<Item>, default: Option<&str>) -> Select {
    let mut select = Select::new(message, items);
    select.default = default.map(str::to_owned);
    select.start();
    select
}

/// The profile's name, checked as it is typed so a bad one is corrected in place
/// (`check` says why not). The answer is the name as typed; run it through `check` to store it.
pub fn profile_name<'a>(
    check: &'a dyn Fn(&str) -> Result<(), String>,
    suggestion: &str,
) -> Input<'a> {
    Input::new(
        "Name for this profile (you will run it as `cdeck <name>`):",
        suggestion,
    )
    .validated(check)
}

/// The row of [`provider`] that opens the search.
pub const ANOTHER: &str = "another";

/// What provider the profile is for: the providers with a driver of their own and those a
/// subscription is signed in to, as they describe themselves; the rest of the table behind one row
/// that searches it. A new provider adds no code here.
#[must_use]
pub fn provider() -> Select {
    let listing = crate::providers::listing();
    let mut items: Vec<Item> = listing
        .iter()
        .filter(|entry| entry.enabled && entry.featured)
        .map(|entry| Item::named(entry.what, entry.id.as_str(), Some(entry.description)))
        .collect();
    items.push(Item::named(
        "Another provider",
        ANOTHER,
        Some(&format!(
            "one of {}, found by its name, a key of yours or its address",
            listing.len()
        )),
    ));
    select("What is this profile?", items, None)
}

/// What finds a provider in the table. Shown as asterisks: it may be a key.
#[must_use]
pub fn provider_search() -> Password<'static> {
    Password::new("Its name, a key of yours or its address:").masked('*')
}

/// Which of several matches (`id`, name) is meant; the answer is the id.
#[must_use]
pub fn which_provider(rows: &[(&str, &str)]) -> Select {
    let items = rows
        .iter()
        .map(|(id, name)| Item::named(name, id, Some(id)));
    select("Which one?", items.collect(), None)
}

/// How an account of a provider with several ways in is let in: (label, way).
#[must_use]
pub fn way_in(provider: &str, ways: &[(String, &str)]) -> Select {
    let items = ways
        .iter()
        .map(|(label, way)| Item::named(label, way, None));
    select(
        &format!("How is this {provider} account let in?"),
        items.collect(),
        None,
    )
}

/// Something the provider asks for, by its name in the table (`region`, `account_id`).
#[must_use]
pub fn setting(name: &str) -> Input<'static> {
    Input::new(format!("Its {}:", name.replace('_', " ")), "").validated(&|text: &str| {
        if text.trim().is_empty() {
            Err("It is needed.".to_owned())
        } else {
            Ok(())
        }
    })
}

/// How an account let in by a key is paid for.
#[must_use]
pub fn plan() -> Select {
    select(
        "How is this account paid for?",
        vec![
            Item::named(
                "Per token",
                "metered",
                Some("under a daily budget; used after every subscription"),
            ),
            Item::named(
                "A monthly credit",
                "credits",
                Some("spent before it lapses"),
            ),
            Item::named(
                "A flat plan",
                "subscription",
                Some("the same price, used or not"),
            ),
            Item::named("Free", "free", Some("a free tier or a trial")),
        ],
        None,
    )
}

/// An amount in US dollars.
pub fn amount<'a>(message: &str, check: &'a dyn Fn(&str) -> Result<(), String>) -> Input<'a> {
    Input::new(message, "").validated(check)
}

/// Whether a typed amount is one.
pub fn check_amount(text: &str) -> Result<(), String> {
    match text.trim().trim_start_matches('$').parse::<f64>() {
        Ok(usd) if usd.is_finite() && usd > 0.0 => Ok(()),
        _ => Err("An amount above zero, such as 5".to_owned()),
    }
}

/// What a profile shares with the main Claude Code setup: `all`, `config`, `history` or `none`.
#[must_use]
pub fn sharing() -> Select {
    select(
        "What should this profile share with your main Claude Code setup?",
        vec![
            Item::named(
                "Settings and history",
                "all",
                Some(
                    "Ready to use at once: your settings, skills, commands and agents, plus /resume and prompt history",
                ),
            ),
            Item::named(
                "Settings only",
                "config",
                Some(
                    "Your setup, but its own transcripts and prompt history. Sensible when one profile is work and another personal",
                ),
            ),
            Item::named(
                "History only",
                "history",
                Some("Shared transcripts and prompt history, but its own settings"),
            ),
            Item::named(
                "Nothing",
                "none",
                Some("A clean Claude Code, configured from scratch"),
            ),
        ],
        None,
    )
}

/// Copying MCP servers duplicates any secrets in their definitions, so the ones
/// carrying values are named first. The answer is `yes` or `no`.
#[must_use]
pub fn copy_mcp(names: &[String], with_secrets: &[String]) -> Select {
    let secret_note = if with_secrets.is_empty() {
        String::new()
    } else {
        format!(
            " {} carry values that are probably secrets.",
            with_secrets.join(", ")
        )
    };
    let plural = if names.len() == 1 { "" } else { "s" };
    select(
        &format!(
            "Copy your {} MCP server{plural} into this profile?{secret_note}",
            names.len()
        ),
        vec![
            Item::named("Yes, copy them", "yes", Some(&names.join(", "))),
            Item::named("No, start without MCP servers", "no", None),
        ],
        None,
    )
}

/// Which profile to remove: the answer is its name.
#[must_use]
pub fn which_to_remove(profiles: &[(String, String)]) -> Select {
    select(
        "Which profile do you want to remove?",
        profiles
            .iter()
            .map(|(name, description)| Item::named(name, name, Some(description)))
            .collect(),
        None,
    )
}

/// The base URL of a local model server (`check` says why a URL is not one).
pub fn server_url(check: &dyn Fn(&str) -> Result<(), String>) -> Input<'_> {
    Input::new("Its base URL (where /v1/models answers)", "").validated(check)
}

/// Whether a typed server address is an http or https one with a host (`/^https?:\/\/\S+$/`).
pub fn check_server_url(text: &str) -> Result<(), String> {
    let typed = text.trim();
    let rest = typed
        .strip_prefix("http://")
        .or_else(|| typed.strip_prefix("https://"));
    if rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace)) {
        Ok(())
    } else {
        Err("An http or https address with host and port, such as ml.lan:8003 over http".to_owned())
    }
}

/// Which of a server's models this profile is for; the answer is the model's id.
#[must_use]
pub fn served_model(served: &[(String, Option<u64>)]) -> Select {
    select(
        "The server hosts several models. Which one is this profile for?",
        served
            .iter()
            .map(|(id, window)| {
                let description = window.map(|w| format!("{w} tokens of context"));
                Item::named(id, id, description.as_deref())
            })
            .collect(),
        None,
    )
}

/// The tier a hosted model stands in for: `T4` (haiku work) to `T1` (fable work).
#[must_use]
pub fn stand_in(model: &str) -> Select {
    select(
        &format!(
            "Which tier can {model} stand in for? It answers that tier and every weaker tier."
        ),
        vec![
            Item::named(
                "T4 (haiku)",
                "T4",
                Some("quick helpers: summaries, file searches, titles"),
            ),
            Item::named(
                "T3 (sonnet)",
                "T3",
                Some("subagents and helpers too (what most hosted models suit)"),
            ),
            Item::named(
                "T2 (opus)",
                "T2",
                Some(
                    "opus-class work, only where you route T2 to the alternates; the main agent stays on Claude",
                ),
            ),
            Item::named(
                "T1 (fable)",
                "T1",
                Some("fable-class work, which never leaves your own login or an extreme profile"),
            ),
        ],
        Some("T3"),
    )
}

/// A question with named answers; the answer is the chosen value (Node's `confirmChoice`).
#[must_use]
pub fn confirm_choice(message: &str, choices: &[(&str, &str)], default: &str) -> Select {
    select(
        message,
        choices
            .iter()
            .map(|(name, value)| Item::named(name, value, None))
            .collect(),
        Some(default),
    )
}

/// Where to save the models just chosen: `project`, `user` or `none`.
#[must_use]
pub fn save_location(project_path: &str, user_path: &str, user_exists: bool) -> Select {
    select(
        "Save these choices?",
        vec![
            Item::named("This project", "project", Some(project_path)),
            Item::named(
                if user_exists {
                    "User default (update)"
                } else {
                    "User default"
                },
                "user",
                Some(user_path),
            ),
            Item::named("Don't save", "none", Some("use them for this session only")),
        ],
        Some(if user_exists { "project" } else { "user" }),
    )
}

/// A Z.ai coding-plan key, shown as asterisks while it is typed.
#[must_use]
pub fn api_key() -> Password<'static> {
    Password::new("Paste your Z.ai coding-plan API key:")
        .masked('*')
        .validated(&|text: &str| {
            if text.trim().chars().count() >= 16 {
                Ok(())
            } else {
                Err("That does not look like a Z.ai key (expected id.secret).".to_owned())
            }
        })
}

/// A provider's API key, shown as asterisks while it is typed.
#[must_use]
pub fn provider_key(provider: &str) -> Password<'static> {
    Password::new(format!("Paste your {provider} API key:"))
        .masked('*')
        .validated(&|text: &str| {
            if text.trim().chars().count() >= 8 {
                Ok(())
            } else {
                Err("That does not look like a key.".to_owned())
            }
        })
}

/// The launch picker without usage: the profiles by label, the highlighted
/// one's description beneath (Node's ui/menu.js).
#[must_use]
pub fn launch_menu(profiles: &[(String, String, String)], default_id: Option<&str>) -> Select {
    let items: Vec<Item> = profiles
        .iter()
        .map(|(id, label, description)| {
            Item::named(
                label,
                id,
                Some(description)
                    .filter(|d| !d.is_empty())
                    .map(String::as_str),
            )
        })
        .collect();
    let fallback = profiles.first().map(|(id, _, _)| id.as_str());
    let default = default_id
        .filter(|id| profiles.iter().any(|(p, _, _)| p == id))
        .or(fallback);
    let mut select = Select::new("What do you want to launch?", items);
    select.page_size = 12.min(profiles.len() + 1);
    select.default = default.map(str::to_owned);
    select.start();
    select
}

/// A hosted model the model wizard offers, with its context window in tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    pub id: String,
    pub context_window: u64,
}

/// "1M context" from a million tokens up, else "205K context".
#[must_use]
pub fn describe_context_window(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        "1M context".to_owned()
    } else {
        format!("{}K context", (tokens + 500) / 1000)
    }
}

/// What Claude Code assumes of a model whose window nobody told it.
pub const FALLBACK_CONTEXT_WINDOW: u64 = 200_000;

/// The sentinel value of the custom-model row.
pub const CUSTOM_MODEL: &str = "__custom__";

/// One model picker: the known models, the current one marked, and a row to type another id.
#[must_use]
pub fn model_picker(message: &str, models: &[ModelEntry], current: &str) -> Select {
    let mut rows: Vec<(String, String)> = models
        .iter()
        .map(|m| (m.id.clone(), describe_context_window(m.context_window)))
        .collect();
    if !current.is_empty() && !rows.iter().any(|(id, _)| id == current) {
        // A model the list does not know is shown with the window Claude Code assumes.
        rows.insert(
            0,
            (
                current.to_owned(),
                describe_context_window(FALLBACK_CONTEXT_WINDOW),
            ),
        );
    }
    let mut items: Vec<Item> = rows
        .iter()
        .map(|(id, window)| {
            Item::named(
                &format!("{id}  ({window})"),
                id,
                (id == current).then_some("current selection"),
            )
        })
        .collect();
    items.push(Item::Separator);
    items.push(Item::named("Enter a custom model id", CUSTOM_MODEL, None));
    let mut picker = select(message, items, Some(current));
    picker.page_size = 14;
    picker.loop_ = false;
    picker
}

/// A custom model id, checked as it is typed.
pub fn model_id<'a>(current: &str, check: &'a dyn Fn(&str) -> Result<(), String>) -> Input<'a> {
    Input::new("Model id:", current).validated(check)
}

/// Whether a typed model id is one Claude Code can be given.
pub fn check_model_id(text: &str) -> Result<(), String> {
    let id = text.trim();
    let mut chars = id.chars();
    let starts = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    if starts
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']'))
    {
        Ok(())
    } else {
        Err("Use letters, digits, dots and dashes only.".to_owned())
    }
}

/// The three models a first Z.ai launch asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub primary: String,
    pub subagent: String,
    pub fast: String,
}

/// The model wizard (Node's `runModelWizard`): primary, subagent and fast (haiku-class) models.
pub fn run_model_wizard(
    models: &[ModelEntry],
    current: &ModelChoice,
) -> Result<ModelChoice, CliError> {
    let pick = |message: &str, current: &str| -> Result<String, CliError> {
        let value = ask(&mut model_picker(message, models, current))?;
        if value != CUSTOM_MODEL {
            return Ok(value);
        }
        let mut input = model_id(current, &check_model_id);
        Ok(ask(&mut input)?.trim().to_owned())
    };
    let primary = pick("Primary model (what you talk to):", &current.primary)?;
    let subagent_current = if models.iter().any(|m| m.id == current.subagent) {
        current.subagent.as_str()
    } else {
        primary.as_str()
    };
    let subagent = pick(
        "Subagent model (background agents, Task tool):",
        subagent_current,
    )?;
    let flash = models
        .iter()
        .find(|m| m.id.to_lowercase().contains("flash"))
        .map(|m| m.id.as_str());
    let fast_current = [
        current.fast.as_str(),
        flash.unwrap_or_default(),
        subagent.as_str(),
    ]
    .into_iter()
    .find(|c| !c.is_empty())
    .unwrap_or_default();
    let fast = pick("Fast model (haiku-class helpers, summaries):", fast_current)?;
    Ok(ModelChoice {
        primary,
        subagent,
        fast,
    })
}
