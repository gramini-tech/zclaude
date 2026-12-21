//! `zclaude account add`: create a profile and sign it in. A sign-in that does
//! not finish takes the new profile away again, so a half-made profile never
//! lingers. Asks only what it must: a name, a provider, and what to share.

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::{Home, PathError, folds_case, validate_profile_name};
use serde_json::{Value, json};

use crate::accounts::client;
use crate::providers::{ProviderId, driver, listing};
use crate::ui::wizard;

/// The providers `account add` takes, as the drivers declare them.
#[must_use]
pub(crate) fn addable() -> Vec<&'static str> {
    listing()
        .into_iter()
        .filter(|entry| entry.enabled)
        .map(|entry| entry.id.as_str())
        .collect()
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
/// `--provider` as one the drivers take (`OpenAI` and `xAI` are listed as disabled until
/// theirs land), or a usage error.
pub(crate) fn parse_provider(value: Option<&str>) -> Result<Option<ProviderId>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let known = addable();
    ProviderId::parse(value)
        .filter(|id| known.contains(&id.as_str()))
        .map(Some)
        .ok_or_else(|| {
            CliError::usage(format!("--provider does not accept \"{value}\"."))
                .with_hint(format!("Use {}.", known.join(", ")))
        })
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
    let interactive = cli::interactive();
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
        None => ask_name(&check)?,
    };
    let provider = ask_provider(provider_flag, interactive)?;
    if provider == ProviderId::Local {
        return add_local(parsed, env, &client, &name, interactive);
    }
    if provider == ProviderId::Google {
        return add_google(parsed, env, &client, &name, interactive);
    }
    let share = ask_share(parsed.value("share"), interactive)?;
    // Trusted folders come along whenever settings are shared; MCP servers are
    // asked about only when there are some, naming the ones that carry secrets.
    let seed = Seed::read(env);
    let mcp = interactive && ask_mcp(&seed)?;
    let trust = share.0 && !seed.trusted.is_empty();
    let body = json!({
        "name": name,
        "provider": provider.as_str(),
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
        driver(provider).label(),
        crate::accounts::list::describe_share(share)
    ));
    // Without a terminal an Anthropic sign-in has no browser to come back to.
    let zai_key_given =
        provider == ProviderId::Zai && crate::accounts::store::explicit_zai_key(env).is_some();
    if parsed.flag("noLogin") || (!interactive && !zai_key_given) {
        cli::info(&format!(
            "Sign it in with `zclaude account login {record_name}`, or just run `zclaude {record_name}`."
        ));
        return Ok(exit::OK);
    }
    first_sign_in(&record, &record_name, parsed, env, &client)
}

/// The name, asked for and checked as it is typed so a bad one is corrected in place.
fn ask_name(check: &dyn Fn(&str) -> Result<String, CliError>) -> Result<String, CliError> {
    let validate = |raw: &str| check(raw).map(|_| ()).map_err(|e| e.message);
    let typed = wizard::ask(&mut wizard::profile_name(&validate, ""))?;
    check(&typed)
}

/// The provider, given as a flag or asked for.
fn ask_provider(flag: Option<ProviderId>, interactive: bool) -> Result<ProviderId, CliError> {
    if let Some(provider) = flag {
        return Ok(provider);
    }
    if !interactive {
        return Err(CliError::usage(
            "Adding a profile without a terminal needs both a name and a provider.",
        )
        .with_hint("Example: zclaude account add work --provider anthropic --no-login"));
    }
    let choice = wizard::ask(&mut wizard::provider())?;
    ProviderId::parse(&choice).ok_or_else(|| {
        CliError::internal(format!("{choice} is not a provider this zclaude can add."))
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
    let choice = wizard::ask(&mut wizard::sharing())?;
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

/// `account add <name> --provider local --url <base> [--model id] [--stand-in T4]`.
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
            let answer = wizard::ask(&mut wizard::server_url(&wizard::check_server_url))?;
            crate::accounts::local::server_url(&answer)?
        }
        None => {
            return Err(CliError::usage(
                "A local profile needs --url, such as http://ml.lan:8003.",
            ));
        }
    };
    cli::info(&format!("Asking {url} what it serves…"));
    let mut model = parsed.value("model").map(str::to_owned);
    let mut stand_in = crate::accounts::local::parse_stand_in(parsed.value("stand-in"))?;
    if interactive {
        // A server hosting several models is asked which, and the tier is asked too, T3 suggested.
        let served =
            crate::accounts::server::list_models(&url, &crate::accounts::server::timeouts())
                .unwrap_or_default();
        let named = model.clone();
        let chosen = match (named, served.as_slice()) {
            (Some(named), _) => Some(named),
            (None, [only]) => Some(only.id.clone()),
            (None, many) if many.len() > 1 => {
                let rows: Vec<(String, Option<u64>)> = many
                    .iter()
                    .map(|s| (s.id.clone(), s.context_window))
                    .collect();
                let id = wizard::ask(&mut wizard::served_model(&rows))?;
                model = Some(id.clone());
                Some(id)
            }
            (None, _) => None,
        };
        if stand_in.is_none()
            && let Some(id) = chosen
        {
            let asked = wizard::ask(&mut wizard::stand_in(&id))?;
            stand_in = crate::model::tiers::Tier::parse(&asked);
        }
    }
    let body = json!({ "name": name, "provider": "local", "url": url, "model": model, "standIn": stand_in.map(crate::model::tiers::Tier::as_str) });
    // The tool probe of a slow server can take two minutes.
    let slow = client::connect(env)?.with_timeout(std::time::Duration::from_secs(150));
    let made = slow.post("profiles", &body)?;
    let record = made.get("profile").cloned().unwrap_or(Value::Null);
    let server = record.get("server").cloned().unwrap_or(Value::Null);
    let tools = server.get("tools") == Some(&Value::Bool(true));
    cli::info(&format!(
        "Checking whether {} answers tool calls…",
        server.get("id").and_then(Value::as_str).unwrap_or_default()
    ));
    cli::success(&format!(
        "Added \"{}\": a {} model server.",
        client::text(&record, "name"),
        crate::accounts::local::describe_network(&client::text(&server, "network"))
    ));
    cli::info(&format!(
        "  {}",
        crate::accounts::local::describe_model(
            server.get("model").unwrap_or(&Value::Null),
            &client::text(&server, "standIn")
        )
    ));
    if !tools {
        let detail = client::text(&made, "toolsDetail");
        cli::warn(&format!(
            "  It gets only requests without tools, which leaves out most subagent work: {detail}"
        ));
    }
    if client::text(&server, "network") == "internet" {
        cli::warn(
            "  It is not on this machine, your LAN or a VPN, so requests to it cross the internet.",
        );
    }
    let stand_in = client::text(&server, "standIn");
    if stand_in == "T1" || stand_in == "T2" {
        cli::info(&format!(
            "  The main agent's {stand_in} work stays on Claude: it reaches this server only where you route that tier to the alternates."
        ));
    }
    cli::info("  It takes work when the router is on (`zclaude router on`).");
    Ok(exit::OK)
}

/// The Gemini key: `GEMINI_API_KEY` where there is no terminal (or `--api-key` was not given),
/// else typed without echo.
pub(crate) fn gemini_key(
    parsed: &Parsed,
    env: &Env,
    interactive: bool,
) -> Result<String, CliError> {
    if let Some(key) = env.pick(crate::providers::google::KEY_ENV)
        && (!interactive || !parsed.flag("apiKey"))
    {
        return Ok(key.to_owned());
    }
    if !interactive {
        return Err(CliError::usage(
            "A Google profile needs its Gemini key: set GEMINI_API_KEY, or run this in a terminal.",
        ));
    }
    Ok(
        wizard::ask_secret(&mut wizard::gemini_key(), "The Gemini key")?
            .trim()
            .to_owned(),
    )
}

/// `account add <name> --provider google --project <id> [--limits <json>] [--email <address>]`:
/// the key (`GEMINI_API_KEY` or typed), the project it belongs to and the limits declared for it.
fn add_google(
    parsed: &Parsed,
    env: &Env,
    client: &Client,
    name: &str,
    interactive: bool,
) -> Outcome {
    let Some(project) = parsed.value("project") else {
        return Err(CliError::usage(
            "A Google profile needs the GCP project its key belongs to: --project <id>.",
        )
        .with_hint(
            r#"Example: zclaude account add research --provider google --project my-research-1234 --limits '{"plan":"free"}'"#,
        ));
    };
    let limits: Value = match parsed.value("limits") {
        None => Value::Null,
        Some(text) => serde_json::from_str(text).map_err(|e| {
            CliError::usage(format!("--limits is not JSON ({e})")).with_hint(
                r#"Examples: '{"plan":"free"}', '{"plan":"metered","dailyBudgetUsd":5}', '{"plan":"credits","monthlyUsd":10,"rolloverMonths":12}'"#,
            )
        })?,
    };
    let key = gemini_key(parsed, env, interactive)?;
    let body = json!({
        "name": name,
        "provider": "google",
        "project": project,
        "limits": limits,
        "apiKey": key,
        "email": parsed.value("email").unwrap_or_default(),
    });
    let made = client.post("profiles", &body)?;
    let record = made.get("profile").cloned().unwrap_or(Value::Null);
    cli::success(&format!(
        "Added \"{}\" ({}, {}), key {} stored in {}.",
        client::text(&record, "name"),
        driver(ProviderId::Google).label(),
        client::text(&record, "identity"),
        cli::mask(&key),
        client::text(&made, "location")
    ));
    for warning in made
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        cli::warn(&format!("  {warning}"));
    }
    cli::info("  It takes research work when the router is on (`zclaude router on`).");
    Ok(exit::OK)
}

/// Whether to copy the main setup's MCP servers; only when there are some.
fn ask_mcp(seed: &Seed) -> Result<bool, CliError> {
    let every: Vec<String> = seed.servers().into_iter().map(str::to_owned).collect();
    if every.is_empty() {
        return Ok(false);
    }
    let answer = wizard::ask(&mut wizard::copy_mcp(&every, &seed.servers_with_secrets))?;
    Ok(answer == "yes")
}
