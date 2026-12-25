//! The command line's part for accounts that serve models and nothing more: finding the provider,
//! `account add` with what that provider asks for, and the sign-ins cdeck runs itself. Every
//! question is read off the provider's own declarations (`providers::Driver`), so a row of the
//! table needs no code here.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::accounts::client;
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::providers::{
    AuthKind, AuthScheme, Driver, ProviderId, Question, SignIn, Way, driver, keyed,
};
use crate::ui::wizard;

/// How many matches an error names before it stops.
const NAMED: usize = 8;

/// A provider by its name, or by words, a key or an address that find exactly one row of the
/// table. What was given is not said back when it was a key.
///
/// # Errors
///
/// Nothing matches, or several do; the hint names them.
pub(crate) fn provider_named(word: &str) -> Result<ProviderId, CliError> {
    if let Some(id) = ProviderId::parse(word) {
        return Ok(id);
    }
    let found = keyed::search(word);
    match found.rows.as_slice() {
        [only] => Ok(ProviderId::Keyed(&only.id)),
        [] => Err(CliError::usage(if found.kind == "key" {
            "No provider is known by that key.".to_owned()
        } else {
            format!("No provider is called \"{word}\".")
        })
        .with_hint("`cdeck account providers [text]` lists them.")),
        several => {
            let names: Vec<&str> = several
                .iter()
                .take(NAMED)
                .map(|row| row.id.as_str())
                .collect();
            let more = several.len().saturating_sub(NAMED);
            let rest = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            Err(
                CliError::usage(format!("{} providers match that.", several.len()))
                    .with_hint(format!("Name one: {}{rest}.", names.join(", "))),
            )
        }
    }
}

/// `cdeck account providers [text]`: what `account add` takes, each with its ways in.
pub fn providers(parsed: &Parsed) -> Outcome {
    let text = parsed.arg(1).unwrap_or_default().trim().to_owned();
    let found: Vec<ProviderId> = keyed::search(&text)
        .rows
        .iter()
        .map(|row| ProviderId::Keyed(&row.id))
        .collect();
    let lower = text.to_lowercase();
    let mut listing = crate::providers::listing();
    listing.retain(|entry| {
        text.is_empty()
            || found.contains(&entry.id)
            || entry.id.as_str().contains(&lower)
            || entry.label.to_lowercase().contains(&lower)
    });
    if parsed.flag("json") {
        cli::print_json(&json!(listing));
        return Ok(exit::OK);
    }
    if listing.is_empty() {
        return Err(CliError::usage("No provider matches that.")
            .with_hint("`cdeck account providers` lists every one."));
    }
    let width = listing
        .iter()
        .map(|one| one.id.as_str().len())
        .max()
        .unwrap_or(0);
    for entry in &listing {
        let ways: Vec<&str> = entry.ways.iter().map(|way| way.label.as_str()).collect();
        let ways = if ways.is_empty() {
            String::new()
        } else {
            format!(" · {}", ways.join(", "))
        };
        cli::out(&format!(
            "{:<width$}  {}{ways}",
            entry.id.as_str(),
            entry.label
        ));
    }
    Ok(exit::OK)
}

/// The way in: `--way`, the only one, or the person's choice.
fn way_in(
    driver: &dyn Driver,
    parsed: &Parsed,
    interactive: bool,
) -> Result<&'static AuthScheme, CliError> {
    let schemes: Vec<&'static AuthScheme> = driver
        .auth()
        .iter()
        .filter(|scheme| scheme.enabled && scheme.kind.way().is_some())
        .collect();
    let words: Vec<&str> = schemes
        .iter()
        .filter_map(|s| s.kind.way())
        .map(Way::as_str)
        .collect();
    let wanted = match parsed.value("way") {
        Some(word) => Some(word.to_owned()),
        // A key asked for by its flag is the key's way.
        None if parsed.flag("apiKey") => Some(Way::Key.as_str().to_owned()),
        None if interactive && schemes.len() > 1 => {
            let choices: Vec<(String, &str)> = schemes
                .iter()
                .filter_map(|scheme| {
                    let way = scheme.kind.way()?;
                    Some((scheme.label(), way.as_str()))
                })
                .collect();
            Some(wizard::ask(&mut wizard::way_in(driver.label(), &choices))?)
        }
        None => None,
    };
    let picked = match &wanted {
        Some(word) => schemes
            .iter()
            .find(|s| s.kind.way().map(Way::as_str) == Some(word)),
        None => schemes.first(),
    };
    picked.copied().ok_or_else(|| {
        CliError::usage(format!("{} has no such way in.", driver.label()))
            .with_hint(format!("--way takes: {}.", words.join(", ")))
    })
}

/// `--set name=value,name=value`.
fn settings(text: &str) -> Result<BTreeMap<String, String>, CliError> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.split_once('=')
                .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
                .ok_or_else(|| {
                    CliError::usage(format!(
                        "--set takes name=value, and \"{part}\" is not one."
                    ))
                })
        })
        .collect()
}

/// What the provider asks for: from the command, this shell's environment, the person, or left to
/// its default.
fn answers(
    questions: &[Question],
    parsed: &Parsed,
    env: &Env,
    interactive: bool,
) -> Result<BTreeMap<String, String>, CliError> {
    let mut given = settings(parsed.value("set").unwrap_or_default())?;
    if let Some(project) = parsed.value("project") {
        given.insert("project".to_owned(), project.to_owned());
    }
    if let Some(name) = given
        .keys()
        .find(|name| !questions.iter().any(|q| q.name == **name))
    {
        let known: Vec<&str> = questions.iter().map(|q| q.name.as_str()).collect();
        return Err(
            CliError::usage(format!("This provider does not ask for \"{name}\".")).with_hint(
                if known.is_empty() {
                    "It asks for nothing beside its credential.".to_owned()
                } else {
                    format!("It asks for: {}.", known.join(", "))
                },
            ),
        );
    }
    for question in questions {
        if given.contains_key(&question.name) {
            continue;
        }
        let found = question.environment.iter().find_map(|name| env.pick(name));
        if let Some(found) = found {
            given.insert(question.name.clone(), found.to_owned());
            continue;
        }
        if question.default.is_some() {
            continue;
        }
        if !interactive {
            return Err(
                CliError::usage(format!("This provider needs its {}.", question.name))
                    .with_hint(format!("--set {}=<value>", question.name)),
            );
        }
        let typed = wizard::ask(&mut wizard::setting(&question.name))?;
        given.insert(question.name.clone(), typed.trim().to_owned());
    }
    Ok(given)
}

/// How the account is paid for: `--limits`, or asked where its provider cannot assume it.
fn limits(
    driver: &dyn Driver,
    way: Way,
    parsed: &Parsed,
    interactive: bool,
) -> Result<Value, CliError> {
    const EXAMPLES: &str = r#"Examples: '{"plan":"metered","dailyBudgetUsd":5}', '{"plan":"credits","monthlyUsd":10,"rolloverMonths":12}', '{"plan":"subscription"}', '{"plan":"free"}'"#;
    if let Some(text) = parsed.value("limits") {
        return serde_json::from_str(text).map_err(|e| {
            CliError::usage(format!("--limits is not JSON ({e})")).with_hint(EXAMPLES)
        });
    }
    if !crate::providers::asks_plan(driver, Some(way)) {
        return Ok(Value::Null);
    }
    if !interactive {
        return Err(
            CliError::usage("Say how this account is paid for with --limits.").with_hint(EXAMPLES),
        );
    }
    let plan = wizard::ask(&mut wizard::plan())?;
    let amount = |message: &str| -> Result<f64, CliError> {
        let typed = wizard::ask(&mut wizard::amount(message, &wizard::check_amount))?;
        typed
            .trim()
            .trim_start_matches('$')
            .parse()
            .map_err(|_| CliError::usage(format!("\"{typed}\" is not an amount.")))
    };
    Ok(match plan.as_str() {
        "metered" => {
            json!({ "plan": plan, "dailyBudgetUsd": amount("The most it may spend a day, in US dollars:")? })
        }
        "credits" => {
            json!({ "plan": plan, "monthlyUsd": amount("The credit it has each month, in US dollars:")? })
        }
        _ => json!({ "plan": plan }),
    })
}

/// The key: from the provider's own variable where there is no terminal (or `--api-key` was not
/// given), else typed without echo.
fn key(
    scheme: &AuthScheme,
    driver: &dyn Driver,
    parsed: &Parsed,
    env: &Env,
) -> Result<String, CliError> {
    let interactive = cli::interactive();
    let variable = scheme.sign_in.iter().find_map(|method| match method {
        SignIn::EnvKey(name) => Some(*name),
        _ => None,
    });
    if let Some(key) = variable.and_then(|name| env.pick(name))
        && (!interactive || !parsed.flag("apiKey"))
    {
        return Ok(key.trim().to_owned());
    }
    let label = driver.label();
    if !interactive {
        return Err(CliError::usage(match variable {
            Some(name) => {
                format!("A {label} profile needs its key: set {name}, or run this in a terminal.")
            }
            None => format!("A {label} profile needs its key: run this in a terminal."),
        }));
    }
    if let Some(page) = driver.keys_page() {
        cli::info(&format!("Keys are made at {page}"));
    }
    let typed = wizard::ask_secret(&mut wizard::provider_key(label), "The key")?;
    Ok(typed.trim().to_owned())
}

/// `account add <name> --provider <one of the table, or google>`.
pub(crate) fn add(
    parsed: &Parsed,
    env: &Env,
    client: &Client,
    provider: ProviderId,
    name: &str,
    interactive: bool,
) -> Outcome {
    let driver = driver(provider);
    let scheme = way_in(driver, parsed, interactive)?;
    let way = scheme.kind.way().unwrap_or(Way::Key);
    let asked = answers(&driver.asks(), parsed, env, interactive)?;
    let limits = limits(driver, way, parsed, interactive)?;
    let key = if way == Way::Key {
        key(scheme, driver, parsed, env)?
    } else {
        String::new()
    };
    let body = json!({
        "name": name,
        "provider": provider.as_str(),
        "way": way.as_str(),
        "asked": asked,
        "limits": limits,
        "apiKey": key,
        "email": parsed.value("email").unwrap_or_default(),
        "check": way == Way::Key,
    });
    let made = client.post("profiles", &body)?;
    let record = made.get("profile").cloned().unwrap_or(Value::Null);
    let name = client::text(&record, "name");
    let label = driver.label();
    match way {
        Way::Key => cli::success(&format!(
            "Added \"{name}\" ({label}), key {} stored in {}.",
            cli::mask(&key),
            client::text(&made, "location")
        )),
        Way::Subscription => cli::success(&format!("Created \"{name}\" ({label}).")),
        Way::Command => cli::success(&format!(
            "Added \"{name}\" ({label}). It uses {}.",
            scheme.label()
        )),
    }
    let warnings = made.get("warnings").and_then(Value::as_array);
    for warning in warnings.into_iter().flatten().filter_map(Value::as_str) {
        cli::warn(&format!("  {warning}"));
    }
    if way == Way::Subscription {
        if parsed.flag("noLogin") || !interactive {
            cli::info(&format!("Sign it in with `cdeck account login {name}`."));
            return Ok(exit::OK);
        }
        let code = crate::accounts::cmd_add::first_sign_in(&record, &name, parsed, env, client)?;
        if code != exit::OK {
            return Ok(code);
        }
    }
    cli::info("  It takes work when the router is on (`cdeck router on`).");
    Ok(exit::OK)
}

/// `account login` of an account whose credential is a key: replaced.
pub(crate) fn sign_in_key(
    name: &str,
    provider: ProviderId,
    scheme: &AuthScheme,
    parsed: &Parsed,
    env: &Env,
    client: &Client,
) -> Outcome {
    let key = key(scheme, driver(provider), parsed, env)?;
    let stored = client.post(
        &format!("profiles/{name}/login"),
        &json!({ "check": true, "key": {
            "apiKey": key,
            "email": parsed.value("email").unwrap_or_default(),
            "source": "manual",
        }}),
    )?;
    cli::success(&format!(
        "Key {} stored in {} for \"{name}\".",
        cli::mask(&key),
        client::text(&stored, "location")
    ));
    Ok(exit::OK)
}

/// The person's yes to what a sign-in brings with it; `--yes` is one given beforehand.
fn agreed(notice: &str, parsed: &Parsed) -> Result<(), CliError> {
    if notice.is_empty() {
        return Ok(());
    }
    cli::warn(notice);
    if parsed.flag("yes") {
        return Ok(());
    }
    if !cli::interactive() {
        return Err(CliError::usage("This sign-in needs your yes to that.")
            .with_hint("Add --yes to agree to it."));
    }
    let answer = wizard::choose(
        "Sign in, and let it be sent your code?",
        &[("No", "no"), ("Yes, sign in", "yes")],
        "no",
    )?;
    if answer != "yes" {
        return Err(CliError::new(exit::INTERRUPTED, "Nothing was signed in."));
    }
    Ok(())
}

/// `account login` of an account signed in to a subscription: the daemon runs the sign-in, the
/// person opens the page here.
pub(crate) fn sign_in_subscription(name: &str, parsed: &Parsed, client: &Client) -> Outcome {
    let path = format!("profiles/{name}/login");
    let notice = client::text(&client.get(&path)?, "notice");
    agreed(&notice, parsed)?;
    client.post(
        &path,
        &json!({
            "step": "start",
            "clientId": parsed.value("client-id"),
            "clientSecret": parsed.value("client-secret"),
            "agreed": true,
        }),
    )?;
    let mut told = false;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let stands = client.get(&path)?;
        let flow = stands.get("flow").cloned().unwrap_or(Value::Null);
        match client::text(&flow, "state").as_str() {
            "waiting" | "judging" => {
                let url = client::text(&flow, "url");
                if told || url.is_empty() {
                    continue;
                }
                told = true;
                let code = client::text(&flow, "userCode");
                cli::info(&format!(
                    "Signing in to \"{name}\" in your browser:\n  {url}"
                ));
                if !code.is_empty() {
                    cli::info(&format!("Enter this code there: {code}"));
                }
                if !parsed.flag("noBrowser") {
                    crate::ui::browser::show(&url, None);
                }
            }
            "done" => {
                let result = flow.get("result").cloned().unwrap_or(Value::Null);
                return Ok(crate::accounts::cmd_login::ended(name, &result));
            }
            _ => {
                return Err(CliError::new(
                    exit::AUTH,
                    format!("The sign-in of \"{name}\" was cancelled."),
                ));
            }
        }
    }
}

/// Take what an account holds off this machine, and say where it still stands.
pub(crate) fn sign_out(name: &str, record: &Value, client: &Client) -> Outcome {
    let done = client.post(
        &format!("profiles/{name}/login"),
        &json!({ "step": "logout" }),
    )?;
    said_removed(name, record, done.get("removed"));
    Ok(exit::OK)
}

/// What was removed of an account's credential, and where the key itself is still good.
pub(crate) fn said_removed(name: &str, record: &Value, removed: Option<&Value>) {
    let Some((provider, scheme)) = scheme_of(record) else {
        return;
    };
    let driver = driver(provider);
    let what = match scheme.kind {
        AuthKind::MintedKey | AuthKind::ApiKey => "key",
        AuthKind::SubscriptionOAuth => "sign-in",
        AuthKind::VendorProgram => {
            cli::info(&format!(
                "\"{name}\" uses {}, which cdeck does not sign out.",
                scheme.label()
            ));
            return;
        }
        AuthKind::OAuthLineage | AuthKind::NoAuth => return,
    };
    let label = driver.label();
    let from: Vec<&str> = removed
        .and_then(Value::as_array)
        .map(|places| places.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if from.is_empty() {
        cli::info(&format!("\"{name}\" had no stored {label} {what}."));
        return;
    }
    cli::success(&format!(
        "Removed the {label} {what} for \"{name}\" from: {}.",
        from.join(", ")
    ));
    if what == "key" {
        cli::info(&match driver.keys_page() {
            Some(page) => {
                format!("The key itself still works. Revoke it at {page} if you no longer need it.")
            }
            None => format!("The key itself still works until you revoke it at {label}."),
        });
    }
}

/// A record's provider and the scheme of the way in it uses.
pub(crate) fn scheme_of(record: &Value) -> Option<(ProviderId, &'static AuthScheme)> {
    let provider = ProviderId::parse(&client::text(record, "provider"))?;
    let way = Way::parse(&client::text(record, "auth"));
    Some((provider, crate::providers::scheme(provider, way)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_is_found_by_its_name_its_words_a_key_or_an_address() {
        let id = |word: &str| provider_named(word).map(ProviderId::as_str);
        assert_eq!(id("xai"), Ok("xai"));
        assert_eq!(id("databr"), Ok("databricks"));
        assert_eq!(id("xai-0000000000000000"), Ok("xai"));
        assert_eq!(id("https://api.x.ai/v1"), Ok("xai"));
        let several = id("cloudflare").unwrap_err();
        assert!(several.hint.unwrap().contains("cloudflare-workers-ai"));
        let unheard = id("no-such-one").unwrap_err().message;
        assert!(unheard.contains("no-such-one"), "{unheard}");
        assert_eq!(id("gsk_not-a-real-key-000"), Ok("groq"));
        let several = id("https://api.minimax.io/anthropic/v1").unwrap_err();
        assert!(several.hint.unwrap().contains("minimax-coding-plan"));
        let secret = id("sk-not-a-real-key-000").unwrap_err();
        assert!(
            !format!("{secret:?}").contains("not-a-real"),
            "a key is never said back: {secret:?}"
        );
    }

    #[test]
    fn what_a_provider_asks_for_comes_from_the_command_the_environment_or_its_default() {
        let questions = driver(ProviderId::parse("google-vertex").unwrap()).asks();
        let names: Vec<&str> = questions.iter().map(|q| q.name.as_str()).collect();
        assert_eq!(names, ["location", "project"]);
        let parsed = |args: &[&str]| {
            let argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            cli::parse(&argv).unwrap()
        };
        let env = Env::from_pairs([("GOOGLE_VERTEX_LOCATION", "europe-west4")]);
        let from = |args: &[&str]| answers(&questions, &parsed(args), &env, false);
        let given = from(&["account", "add", "v", "--project", "mine"]).unwrap();
        assert_eq!(
            given.get("location").map(String::as_str),
            Some("europe-west4")
        );
        assert_eq!(given.get("project").map(String::as_str), Some("mine"));
        let over = from(&[
            "account",
            "add",
            "v",
            "--set",
            "project=a, location=us-east5",
        ])
        .unwrap();
        assert_eq!(over.get("location").map(String::as_str), Some("us-east5"));
        let missing = from(&["account", "add", "v"]).unwrap_err();
        assert!(missing.message.contains("project"), "{missing}");
        let unknown = from(&["account", "add", "v", "--set", "project=a,colour=red"]).unwrap_err();
        assert!(unknown.message.contains("colour"), "{unknown}");
        let gitlab = driver(ProviderId::parse("gitlab").unwrap()).asks();
        assert!(gitlab.iter().all(|q| q.default.is_some()), "{gitlab:?}");
        assert!(
            answers(&gitlab, &parsed(&["account", "add", "g"]), &env, false)
                .unwrap()
                .is_empty()
        );
    }
}
