//! `zclaude account add`: create a profile and sign it in. A sign-in that does
//! not finish takes the new profile away again, so a half-made profile never
//! lingers. Asks only what it must: a name, a provider, and what to share.

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::{Home, PathError, folds_case, validate_profile_name};
use serde_json::{Value, json};

use crate::accounts::client;

/// How a provider reads in a sentence.
#[must_use]
pub fn provider_label(provider: &str) -> &'static str {
    match provider {
        "vllm" => "local model server",
        "zai" => "Z.ai GLM Coding Plan",
        _ => "Anthropic account",
    }
}

/// A refused name as Node words it.
pub(crate) fn name_error(error: &PathError) -> CliError {
    let hint = name_hint(error);
    let refused = CliError::usage(node_words(error));
    if hint.is_empty() {
        refused
    } else {
        refused.with_hint(hint)
    }
}

/// Node's own words for a refused name (paths.js `validateProfileName`).
pub(crate) fn node_words(error: &PathError) -> String {
    match error {
        PathError::EmptyName => "A profile name is required.".to_owned(),
        PathError::TooLong => format!(
            "Profile names are at most {} characters.",
            crate::model::paths::MAX_NAME_LENGTH
        ),
        PathError::BadCharacters(raw) => {
            format!("\"{raw}\" contains characters that cannot be used in a profile name.")
        }
        PathError::BadName(raw) => format!("\"{raw}\" is not a valid profile name."),
        PathError::Reserved(name) => format!("\"{name}\" is reserved."),
        PathError::Taken(name) => format!("A profile named \"{name}\" already exists."),
        PathError::Separator(raw) => format!(
            "\"{raw}\" is not a usable profile name: names may not contain path separators."
        ),
        other => other.to_string(),
    }
}

pub(crate) fn name_hint(error: &PathError) -> String {
    match error {
        PathError::EmptyName => "Example: zclaude account add work".to_owned(),
        PathError::BadCharacters(_) => {
            "Use letters, digits, dots, dashes and underscores.".to_owned()
        }
        PathError::BadName(_) => {
            "Start with a letter or digit, then letters, digits, dots, dashes or underscores."
                .to_owned()
        }
        PathError::Reserved(_) => format!(
            "Reserved names: {}.",
            ["claude", "auto", "default", "none", "all"]
                .iter()
                .chain(crate::model::paths::OWN_COMMANDS)
                .chain(crate::model::paths::CLAUDE_COMMANDS)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => String::new(),
    }
}
/// `--provider` as one of the three, or a usage error.
pub(crate) fn parse_provider(value: Option<&str>) -> Result<Option<&'static str>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    match value.trim().to_lowercase().as_str() {
        "anthropic" => Ok(Some("anthropic")),
        "zai" => Ok(Some("zai")),
        "vllm" => Ok(Some("vllm")),
        _ => Err(
            CliError::usage(format!("--provider does not accept \"{value}\"."))
                .with_hint("Use anthropic, zai, vllm."),
        ),
    }
}

/// What the main setup would lend a new profile.
struct Seed {
    source: Value,
    servers_with_secrets: Vec<String>,
    trusted: Vec<String>,
}

impl Seed {
    fn read(env: &Env) -> Self {
        let home = Home::from_env(env).unwrap_or_else(|_| Home::at(""));
        let dir = crate::accounts::paths::default_config_dir(&home, env);
        let source = crate::accounts::seed::read_default_config(&dir);
        Self {
            servers_with_secrets: crate::accounts::seed::mcp_servers_with_secrets(
                source.get("mcpServers"),
            ),
            trusted: crate::accounts::seed::trusted_projects(&source),
            source,
        }
    }

    fn servers(&self) -> Vec<&str> {
        self.source
            .get("mcpServers")
            .and_then(Value::as_object)
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

/// `--share all|config|history|none` as a pair of booleans.
pub(crate) fn parse_share(value: Option<&str>) -> Result<Option<(bool, bool)>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    match value.trim().to_lowercase().as_str() {
        "all" | "both" => Ok(Some((true, true))),
        "config" => Ok(Some((true, false))),
        "history" => Ok(Some((false, true))),
        "none" => Ok(Some((false, false))),
        _ => Err(
            CliError::usage(format!("--share does not accept \"{value}\"."))
                .with_hint("Use all, config, history or none."),
        ),
    }
}

/// Create a profile and sign it in.
pub fn add(parsed: &Parsed, env: &Env) -> Outcome {
    let interactive = crate::accounts::prompt::interactive();
    let given = parsed.arg(1);
    let provider_flag = parse_provider(parsed.value("provider"))?;
    if !interactive && (given.is_none() || provider_flag.is_none()) {
        return Err(CliError::usage(
            "Adding a profile without a terminal needs both a name and a provider.",
        )
        .with_hint("Example: zclaude account add work --provider anthropic --no-login"));
    }
    let client = client::connect(env)?;
    let taken = client::names(&client)?;
    let check = |raw: &str| {
        validate_profile_name(raw, taken.iter().map(String::as_str), folds_case())
            .map_err(|e| name_error(&e))
    };
    let name = match given {
        Some(given) => check(given)?,
        None => crate::accounts::prompt::ask_valid(
            "Name for this profile (you will run it as `zclaude <name>`):",
            check,
        )?,
    };
    let provider = ask_provider(provider_flag, interactive)?;
    if provider == "vllm" {
        return add_local(parsed, env, &client, &name, interactive);
    }
    let share = ask_share(parsed.value("share"), interactive)?;
    // Trusted folders come along whenever settings are shared; MCP servers are
    // asked about only when there are some, naming the ones that carry secrets.
    let seed = Seed::read(env);
    let mcp = interactive && ask_mcp(&seed);
    let trust = share.0 && !seed.trusted.is_empty();
    let body = json!({
        "name": name,
        "provider": provider,
        "share": { "config": share.0, "history": share.1 },
        "mcp": mcp,
        "trust": trust,
    });
    let made = client.post("profiles", &body)?;
    let record = made.get("profile").cloned().unwrap_or(Value::Null);
    let record_name = client::text(&record, "name");
    cli::success(&format!(
        "Created \"{}\" ({}), sharing {}.",
        record_name,
        provider_label(provider),
        crate::accounts::list::describe_share(share)
    ));
    // Without a terminal an Anthropic sign-in has no browser to come back to.
    let zai_key_given =
        provider == "zai" && crate::accounts::store::explicit_zai_key(env).is_some();
    if parsed.flag("noLogin") || (!interactive && !zai_key_given) {
        cli::info(&format!(
            "Sign it in with `zclaude account login {record_name}`, or just run `zclaude {record_name}`."
        ));
        return Ok(exit::OK);
    }
    first_sign_in(&record, &record_name, parsed, env, &client)
}

/// The provider, given as a flag or asked for.
fn ask_provider(flag: Option<&'static str>, interactive: bool) -> Result<&'static str, CliError> {
    if let Some(provider) = flag {
        return Ok(provider);
    }
    if !interactive {
        return Err(CliError::usage(
            "Adding a profile without a terminal needs both a name and a provider.",
        )
        .with_hint("Example: zclaude account add work --provider anthropic --no-login"));
    }
    let choice = crate::accounts::prompt::choose(
        "What is this profile for?",
        &[
            (
                "An Anthropic account (Claude Pro or Max, a Claude Code login)",
                "anthropic",
            ),
            ("A Z.ai GLM Coding Plan key", "zai"),
            (
                "A model server of your own (vLLM, Ollama, anything that answers Anthropic's API)",
                "vllm",
            ),
        ],
        "anthropic",
    )?;
    Ok(match choice.as_str() {
        "zai" => "zai",
        "vllm" => "vllm",
        _ => "anthropic",
    })
}

/// What the new profile shares, from `--share` or a question.
fn ask_share(flag: Option<&str>, interactive: bool) -> Result<(bool, bool), CliError> {
    if let Some(share) = parse_share(flag)? {
        return Ok(share);
    }
    if !interactive {
        return Ok((true, true));
    }
    let choice = crate::accounts::prompt::choose(
        "What should this profile share with your main Claude Code setup?",
        &[
            (
                "Settings and history: ready to use at once, plus /resume and prompt history",
                "all",
            ),
            (
                "Settings only: its own transcripts, sensible when one profile is work and another personal",
                "config",
            ),
            (
                "History only: shared transcripts and prompt history, its own settings",
                "history",
            ),
            ("Nothing: its own settings and its own history", "none"),
        ],
        "all",
    )?;
    Ok(parse_share(Some(choice.as_str()))?.unwrap_or((true, true)))
}

/// Sign a new profile in, or take it away again when that does not finish.
fn first_sign_in(
    record: &Value,
    record_name: &str,
    parsed: &Parsed,
    env: &Env,
    client: &Client,
) -> Outcome {
    match crate::accounts::cmd_login::sign_in(record, parsed, env, client) {
        Ok(code) if code == exit::OK => Ok(exit::OK),
        Ok(code) => {
            undo(client, record_name);
            Err(CliError::new(
                code,
                format!("\"{record_name}\" was not added, because its sign-in did not finish."),
            )
            .with_hint(format!(
                "Run `zclaude account add {record_name}` to try again, or add --no-login to sign in later."
            )))
        }
        Err(error) => {
            undo(client, record_name);
            Err(error)
        }
    }
}

/// Take a profile whose first sign-in failed away again, login and all.
fn undo(client: &Client, name: &str) {
    match client::delete_with(
        client,
        &format!("profiles/{name}"),
        &json!({ "force": true }),
    ) {
        Ok(_) | Err(_) => cli::info(&format!("Removed the unfinished profile \"{name}\".")),
    }
}

/// `account add <name> --provider vllm --url <base> [--model id] [--class c]`.
fn add_local(
    parsed: &Parsed,
    env: &Env,
    _client: &Client,
    name: &str,
    interactive: bool,
) -> Outcome {
    let url = match parsed.value("url") {
        Some(url) => crate::accounts::local::server_url(url)?,
        None if interactive => {
            let answer =
                crate::accounts::prompt::ask("URL of the server, such as http://ml.lan:8003:")?;
            crate::accounts::local::server_url(&answer)?
        }
        None => {
            return Err(CliError::usage(
                "A local profile needs --url, such as http://ml.lan:8003.",
            ));
        }
    };
    cli::info(&format!("Asking {url} what it serves…"));
    let model = parsed.value("model").map(str::to_owned);
    let class = crate::accounts::local::parse_equivalent(parsed.value("class"))?;
    let body =
        json!({ "name": name, "provider": "vllm", "url": url, "model": model, "class": class });
    // The tool probe of a slow server can take two minutes.
    let slow = client::connect(env)?.with_timeout(std::time::Duration::from_secs(150));
    let made = slow.post("profiles", &body)?;
    let record = made.get("profile").cloned().unwrap_or(Value::Null);
    let tools = record.pointer("/model/tools") == Some(&Value::Bool(true));
    cli::info(&format!(
        "Checking whether {} answers tool calls…",
        record
            .pointer("/model/id")
            .and_then(Value::as_str)
            .unwrap_or_default()
    ));
    cli::success(&format!(
        "Added \"{}\": a {} model server.",
        client::text(&record, "name"),
        crate::accounts::local::describe_network(&client::text(&record, "network"))
    ));
    cli::info(&format!(
        "  {}",
        crate::accounts::local::describe_model(
            record.get("model").unwrap_or(&Value::Null),
            &client::text(&record, "equivalent")
        )
    ));
    if !tools {
        let detail = client::text(&made, "toolsDetail");
        cli::warn(&format!(
            "  It gets only requests without tools, which leaves out most subagent work: {detail}"
        ));
    }
    if client::text(&record, "network") == "internet" {
        cli::warn(
            "  It is not on this machine, your LAN or a VPN, so requests to it cross the internet.",
        );
    }
    let equivalent = client::text(&record, "equivalent");
    if equivalent == "opus" || equivalent == "fable" {
        cli::info(&format!(
            "  The main agent's {equivalent}-class work stays on Claude: it reaches this server only where you route that class to the alternates."
        ));
    }
    cli::info("  It takes work when the router is on (`zclaude router on`).");
    Ok(exit::OK)
}

/// Whether to copy the main setup's MCP servers; only when there are some.
fn ask_mcp(seed: &Seed) -> bool {
    let every = seed.servers();
    if every.is_empty() {
        return false;
    }
    let secret_note = if seed.servers_with_secrets.is_empty() {
        String::new()
    } else {
        format!(
            " {} carry secrets, which are copied too.",
            seed.servers_with_secrets.join(", ")
        )
    };
    crate::accounts::prompt::confirm(
        &format!(
            "Copy {} MCP server(s) from your main setup into this profile?{secret_note}",
            every.len()
        ),
        false,
    )
    .unwrap_or(false)
}
