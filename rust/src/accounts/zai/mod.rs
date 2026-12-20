//! Signing a Z.ai profile in. Z.ai documents no CLI login: its desktop app uses
//! an OAuth authorization-code flow against chat.z.ai with a public client id;
//! zclaude does the same, mints a coding-plan key on the account, checks it
//! against the models endpoint and hands it to the daemon to store under the
//! profile. `--api-key` takes a pasted key instead, and `ZAI_API_KEY` supplies one
//! where there is no terminal.

pub mod api;
pub mod callback;
pub mod native;
pub mod oauth;

use std::io::Write as _;
use std::time::Duration;

use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::json;

use crate::accounts::store::GivenKey;

/// Where Z.ai's console lists a plan's keys.
pub const CONSOLE_KEYS_URL: &str = "https://z.ai/manage-apikey/apikey-list";
const MAX_LOGIN_ATTEMPTS: usize = 3;

/// Every endpoint Z.ai's flow needs, each overridable through the environment so
/// nobody waits for a release if Z.ai moves one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub client_id: String,
    pub authorize_url: String,
    pub token_url: String,
    pub redirect_uri: String,
    pub api_base: String,
    pub biz_login_url: String,
    pub models_url: String,
    pub key_name: String,
}

impl Config {
    #[must_use]
    pub fn from_env(env: &Env) -> Self {
        let pick = |name: &str, fallback: &str| env.pick(name).unwrap_or(fallback).to_owned();
        let mut api_base = pick("ZCLAUDE_BASE_URL", "https://api.z.ai");
        while api_base.ends_with('/') {
            api_base.pop();
        }
        Self {
            client_id: pick("ZAI_OAUTH_CLIENT_ID", "client_P8X5CMWmlaRO9gyO-KSqtg"),
            authorize_url: pick(
                "ZAI_OAUTH_AUTHORIZE_URL",
                "https://chat.z.ai/api/oauth/authorize",
            ),
            token_url: pick(
                "ZAI_OAUTH_TOKEN_URL",
                "https://zcode.z.ai/api/v1/oauth/token",
            ),
            redirect_uri: pick("ZAI_OAUTH_REDIRECT_URI", "zcode://zai-auth/callback"),
            biz_login_url: pick("ZAI_BIZ_LOGIN_URL", &format!("{api_base}/api/auth/z/login")),
            models_url: format!("{api_base}/api/coding/paas/v4/models"),
            api_base,
            key_name: pick("ZCLAUDE_KEY_NAME", "zclaude"),
        }
    }
}

/// How long a browser sign-in may take (`ZCLAUDE_LOGIN_TIMEOUT`, seconds).
#[must_use]
pub fn login_timeout(env: &Env) -> Duration {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let seconds: u64 = env
        .pick("ZCLAUDE_LOGIN_TIMEOUT")
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(300, |n| n.floor() as u64);
    Duration::from_secs(seconds)
}

fn http_detail(check: &api::KeyCheck) -> String {
    match &check.detail {
        Some(detail) if !detail.is_empty() => format!("HTTP {}: {detail}", check.http_status),
        _ => format!("HTTP {}", check.http_status),
    }
}

fn warn_on_check(check: &api::KeyCheck, fresh: bool) {
    match check.status {
        api::KeyStatus::Throttled => {
            cli::warn("The key works but the plan quota is currently exhausted.");
        }
        api::KeyStatus::Inconclusive => cli::warn(&format!(
            "Could not {} the key (HTTP {}); continuing.",
            if fresh {
                "fully validate the new"
            } else {
                "validate"
            },
            check.http_status
        )),
        api::KeyStatus::Valid | api::KeyStatus::Rejected => {}
    }
}

/// Hand the key to the daemon, which stores it under the profile.
fn store(client: &Client, name: &str, given: &GivenKey) -> Result<&'static str, CliError> {
    let body = json!({ "zaiKey": {
        "apiKey": given.api_key,
        "email": given.email,
        "userId": given.user_id,
        "keyName": given.key_name,
        "source": given.source,
    }});
    let stored = client.post(&format!("profiles/{name}/login"), &body)?;
    Ok(
        match stored.get("location").and_then(serde_json::Value::as_str) {
            Some("keychain") => "keychain",
            _ => "file",
        },
    )
}

/// A key handed over outside the browser flow, checked and stored.
fn store_key(
    client: &Client,
    name: &str,
    key: &str,
    given: &GivenKey,
    config: &Config,
    rejected: &dyn Fn(&api::KeyCheck) -> CliError,
    said: &dyn Fn(&str, &str),
) -> Outcome {
    let check = api::check_key(key, config)?;
    if check.status == api::KeyStatus::Rejected {
        return Err(rejected(&check));
    }
    warn_on_check(&check, true);
    let location = store(client, name, given)?;
    said(&given.api_key, location);
    Ok(exit::OK)
}

/// `zclaude account login <zai profile>`: a pasted key with `--api-key`,
/// `ZAI_API_KEY` when there is no terminal, and the browser flow otherwise.
pub fn sign_in(name: &str, parsed: &Parsed, env: &Env, client: &Client) -> Outcome {
    let config = Config::from_env(env);
    let interactive = crate::accounts::prompt::interactive();
    if let Some(key) = crate::accounts::store::explicit_zai_key(env)
        && (!interactive || !parsed.flag("apiKey"))
    {
        let given = GivenKey {
            api_key: key,
            email: String::new(),
            user_id: String::new(),
            key_name: String::new(),
            source: "manual".into(),
        };
        let console = CONSOLE_KEYS_URL;
        return store_key(
            client,
            name,
            &given.api_key,
            &given,
            &config,
            &|check| {
                CliError::new(
                    exit::KEY_REJECTED,
                    format!("Z.ai rejected ZAI_API_KEY ({}).", http_detail(check)),
                )
                .with_hint(format!("Check the key at {console}."))
            },
            &|key, location| {
                cli::success(&format!(
                    "Key {} from ZAI_API_KEY stored in {location} for \"{name}\".",
                    cli::mask(key)
                ));
            },
        );
    }
    if !interactive {
        return Err(CliError::usage(
            "Signing in to Z.ai needs a terminal, or a key in ZAI_API_KEY.",
        )
        .with_hint(format!(
            "Example: ZAI_API_KEY=... zclaude account login {name}"
        )));
    }
    if parsed.flag("apiKey") {
        return manual_key(client, name, &config);
    }
    login_with_retries(client, name, parsed, env, &config)
}

/// A pasted key, checked against the coding-plan API and stored like a given one.
fn manual_key(client: &Client, name: &str, config: &Config) -> Outcome {
    let api_key = loop {
        let typed = crate::accounts::prompt::ask_secret("Paste your Z.ai coding-plan API key:")?;
        if typed.trim().chars().count() >= 16 {
            break typed.trim().to_owned();
        }
        cli::warn("That does not look like a Z.ai key (expected id.secret).");
    };
    let given = GivenKey {
        api_key: api_key.clone(),
        email: String::new(),
        user_id: String::new(),
        key_name: String::new(),
        source: "manual".into(),
    };
    let console = CONSOLE_KEYS_URL;
    store_key(
        client,
        name,
        &api_key,
        &given,
        config,
        &|check| {
            CliError::new(
                exit::KEY_REJECTED,
                format!("Z.ai rejected that key ({}).", http_detail(check)),
            )
            .with_hint(format!(
                "Copy a coding-plan key from {console} and try again."
            ))
        },
        &|key, location| cli::success(&format!("Key {} stored in {location}.", cli::mask(key))),
    )
}

/// The browser flow, up to three times, offering a pasted key in between.
fn login_with_retries(
    client: &Client,
    name: &str,
    parsed: &Parsed,
    env: &Env,
    config: &Config,
) -> Outcome {
    let mut attempt = 1;
    loop {
        match oauth_login(
            client,
            name,
            env,
            config,
            !parsed.flag("paste"),
            parsed.flag("noBrowser"),
        ) {
            Ok(done) => return Ok(done),
            Err(error) if error.code != exit::AUTH => return Err(error),
            Err(error) => {
                cli::error(&error.message);
                if let Some(hint) = &error.hint {
                    cli::warn(hint);
                }
                if attempt >= MAX_LOGIN_ATTEMPTS {
                    return Err(error);
                }
                attempt += 1;
                let next = crate::accounts::prompt::choose(
                    "Sign-in did not complete. What next?",
                    &[
                        ("Try the browser sign-in again", "retry"),
                        ("Paste a Z.ai API key instead", "apikey"),
                        ("Quit", "quit"),
                    ],
                    "retry",
                )?;
                match next.as_str() {
                    "quit" => return Err(CliError::new(exit::INTERRUPTED, "Login cancelled.")),
                    "apikey" => return manual_key(client, name, config),
                    _ => {}
                }
            }
        }
    }
}

/// Authorize in the browser, exchange the code, mint (or reuse) the key, check it, store it.
fn oauth_login(
    client: &Client,
    name: &str,
    env: &Env,
    config: &Config,
    allow_native: bool,
    no_browser: bool,
) -> Outcome {
    let state = oauth::generate_state();
    let url = oauth::build_authorize_url(&state, config)?;
    cli::info("Sign in to Z.ai in your browser to authorize zclaude.");
    let _ = writeln!(std::io::stderr(), "\n  {url}\n");
    let received = callback::receive(
        callback::Receive {
            timeout: login_timeout(env),
            allow_native,
            allow_paste: true,
            no_browser,
        },
        &url,
        env,
    )?;
    let Some(grant) = oauth::parse_callback(&received.text, &state)? else {
        return Err(CliError::new(
            exit::AUTH,
            "No authorization code was provided.",
        ));
    };
    cli::info("Exchanging the authorization code");
    let (code, grant_state) = grant;
    let token = api::exchange_code(&code, &grant_state, config)?;
    let minted = api::mint_key(&token.access_token, config, &|step| cli::debug(step))?;
    let key = minted.api_key.clone();
    let check = api::check_key(&key, config)?;
    if check.status == api::KeyStatus::Rejected {
        return Err(CliError::new(
            exit::AUTH,
            format!(
                "Z.ai issued a key, but the coding-plan API rejected it ({}).",
                http_detail(&check)
            ),
        )
        .with_hint(
            "Make sure a GLM Coding Plan subscription is active on this account at https://z.ai, then run `zclaude account login` again.",
        ));
    }
    warn_on_check(&check, true);
    let given = GivenKey {
        api_key: key,
        email: token.email.clone(),
        user_id: token.user_id.clone(),
        key_name: minted.key_name.clone(),
        source: "oauth".into(),
    };
    let location = store(client, name, &given)?;
    let who = if token.email.is_empty() {
        String::new()
    } else {
        format!(" as {}", token.email)
    };
    cli::success(&format!(
        "Signed in{who}. Key \"{}\" {} and stored in {location}.",
        minted.key_name,
        if minted.created { "created" } else { "reused" }
    ));
    Ok(exit::OK)
}
