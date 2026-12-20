//! What Z.ai is asked during a sign-in: is this key valid, the code for a token,
//! and the token for a durable coding-plan key (login, pick the default
//! organization and project, find or create a key named after this tool, fetch its secret).

use std::fmt::Write as _;
use std::time::Duration;

use crate::model::cli::{CliError, exit};
use serde_json::{Value, json};

use super::Config;
use crate::accounts::http;

const AUTH_MS: Duration = Duration::from_secs(15);
const VALIDATE_MS: Duration = Duration::from_secs(8);

/// What the models endpoint said about a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStatus {
    Valid,
    Rejected,
    Throttled,
    Inconclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheck {
    pub status: KeyStatus,
    pub http_status: u16,
    pub detail: Option<String>,
}

fn str(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// Check a key against the models endpoint (the call Z.ai's own helper makes).
/// Fails only on a network error.
pub fn check_key(api_key: &str, config: &Config) -> Result<KeyCheck, CliError> {
    let response = http::request(
        "GET",
        &config.models_url,
        &[("Authorization", &format!("Bearer {api_key}"))],
        None,
        VALIDATE_MS,
    )?;
    let detail = response
        .json
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| response.json.get("msg").and_then(Value::as_str))
        .filter(|d| !d.is_empty())
        .map(str::to_owned);
    let status = match response.status {
        401 | 403 => KeyStatus::Rejected,
        429 => KeyStatus::Throttled,
        _ if response.ok => KeyStatus::Valid,
        _ => KeyStatus::Inconclusive,
    };
    let detail = detail.or_else(|| {
        (status == KeyStatus::Inconclusive).then(|| response.text.chars().take(200).collect())
    });
    Ok(KeyCheck {
        status,
        http_status: response.status,
        detail,
    })
}

/// The short-lived OAuth access token Z.ai's token endpoint hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub access_token: String,
    pub email: String,
    pub user_id: String,
}

/// Exchange the code for the short-lived Z.ai OAuth access token.
pub fn exchange_code(code: &str, state: &str, config: &Config) -> Result<Token, CliError> {
    let body = json!({ "provider": "zai", "code": code, "redirect_uri": config.redirect_uri, "state": state });
    let record = http::request_envelope("POST", &config.token_url, &[], Some(&body), AUTH_MS, "Token exchange", exit::AUTH)
        .map_err(|e| if e.code == exit::AUTH && e.hint.is_none() {
            e.with_hint("Authorization codes are single-use and expire quickly. Run `zclaude account login` again.")
        } else {
            e
        })?;
    let zai = record.get("zai");
    let first = str(zai
        .and_then(|z| z.get("access_token"))
        .or_else(|| record.get("access_token")));
    let access_token = if first.is_empty() {
        str(zai
            .and_then(|z| z.get("accessToken"))
            .or_else(|| record.get("accessToken")))
    } else {
        first
    };
    if access_token.is_empty() {
        return Err(CliError::new(
            exit::AUTH,
            "Token exchange succeeded but the response carried no access token.",
        ));
    }
    let user = record.get("user");
    Ok(Token {
        access_token,
        email: str(user.and_then(|u| u.get("email"))).to_lowercase(),
        user_id: str(user
            .and_then(|u| u.get("id"))
            .or_else(|| user.and_then(|u| u.get("userId")))
            .or_else(|| user.and_then(|u| u.get("user_id")))),
    })
}

/// A durable coding-plan key: `<id>.<secret>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minted {
    pub api_key: String,
    pub key_name: String,
    pub created: bool,
    pub organization_id: String,
    pub project_id: String,
}

fn id_of(record: &Value, keys: &[&str]) -> String {
    for key in keys {
        match record.get(*key) {
            Some(Value::Number(n)) => return n.to_string(),
            Some(value) => {
                let text = str(Some(value));
                if !text.is_empty() {
                    return text;
                }
            }
            None => {}
        }
    }
    String::new()
}

fn objects(list: Option<&Value>) -> Vec<&Value> {
    list.and_then(Value::as_array)
        .map(|items| items.iter().filter(|item| item.is_object()).collect())
        .unwrap_or_default()
}

/// The default entry of a list: the one flagged default, the one whose name
/// carries the hint, else the first.
fn pick_default<'a>(list: &[&'a Value], name_key: &str, hint: &str) -> Option<&'a Value> {
    list.iter()
        .copied()
        .find(|item| item.get("isDefault") == Some(&Value::Bool(true)))
        .or_else(|| {
            list.iter()
                .copied()
                .find(|item| str(item.get(name_key)).contains(hint))
        })
        .or_else(|| list.first().copied())
}

/// Choose the default organization and project of a customer record.
#[must_use]
pub fn pick_org_project(customer: &Value) -> Option<(String, String)> {
    let org = pick_default(
        &objects(customer.get("organizations")),
        "organizationName",
        "默认机构",
    )?;
    let project = pick_default(&objects(org.get("projects")), "projectName", "默认项目")?;
    let organization_id = id_of(org, &["organizationId", "organization_id", "id"]);
    let project_id = id_of(project, &["projectId", "project_id", "id"]);
    if organization_id.is_empty() || project_id.is_empty() {
        return None;
    }
    Some((organization_id, project_id))
}

fn key_list(data: &Value) -> Vec<&Value> {
    if let Some(items) = data.as_array() {
        return items.iter().collect();
    }
    ["list", "keys", "apiKeys", "records", "data"]
        .iter()
        .find_map(|field| data.get(*field).and_then(Value::as_array))
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ~` as percent-encoded UTF-8.
#[must_use]
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// The business API's token for an OAuth access token.
fn biz_login(token: &str, config: &Config) -> Result<String, CliError> {
    let login = http::request_envelope(
        "POST",
        &config.biz_login_url,
        &[],
        Some(&json!({ "token": token })),
        AUTH_MS,
        "Z.ai business login",
        exit::AUTH,
    )?;
    let first = str(login.get("access_token"));
    let biz_token = if first.is_empty() {
        str(login.get("accessToken"))
    } else {
        first
    };
    if biz_token.is_empty() {
        return Err(CliError::new(
            exit::AUTH,
            "Z.ai business login returned no access token.",
        ));
    }
    Ok(biz_token)
}

/// Where a customer's keys live, from its default organization and project.
fn keys_url_of(
    config: &Config,
    authed: &[(&str, &str)],
) -> Result<(String, String, String), CliError> {
    let customer = http::request_envelope(
        "GET",
        &format!("{}/api/biz/customer/getCustomerInfo", config.api_base),
        authed,
        None,
        AUTH_MS,
        "Customer lookup",
        exit::AUTH,
    )?;
    let Some((organization_id, project_id)) = pick_org_project(&customer) else {
        return Err(CliError::new(
            exit::AUTH,
            "Your Z.ai account has no organization or project to hold an API key.",
        )
        .with_hint(
            "Sign in at https://z.ai, finish onboarding and make sure a GLM Coding Plan is active, then retry.",
        ));
    };
    Ok((
        format!(
            "{}/api/biz/v1/organization/{}/projects/{}/api_keys",
            config.api_base,
            encode(&organization_id),
            encode(&project_id)
        ),
        organization_id,
        project_id,
    ))
}

/// The key named after this tool, created when the account has none.
fn find_or_create_key(
    config: &Config,
    authed: &[(&str, &str)],
    keys_url: &str,
    progress: &dyn Fn(&str),
) -> Result<(Value, bool), CliError> {
    progress(&format!(
        "Looking for an API key named \"{}\"",
        config.key_name
    ));
    let listed = http::request_envelope(
        "GET",
        keys_url,
        authed,
        None,
        AUTH_MS,
        "API key listing",
        exit::AUTH,
    )?;
    let existing = key_list(&listed)
        .into_iter()
        .find(|item| str(item.get("name")) == config.key_name);
    if let Some(record) = existing {
        return Ok((record.clone(), false));
    }
    progress(&format!("Creating API key \"{}\"", config.key_name));
    let made = http::request_envelope(
        "POST",
        keys_url,
        authed,
        Some(&json!({ "name": config.key_name })),
        AUTH_MS,
        "API key creation",
        exit::AUTH,
    )
    .map_err(|e| {
        if e.code == exit::AUTH && e.hint.is_none() {
            e.with_hint(format!(
                "Z.ai refused to create a key. Delete unused keys at {} and retry.",
                super::CONSOLE_KEYS_URL
            ))
        } else {
            e
        }
    })?;
    Ok((made, true))
}

/// The secret of a key record, `<id>.<secret>`.
fn secret_of(authed: &[(&str, &str)], keys_url: &str, record: &Value) -> Result<String, CliError> {
    let first = str(record.get("apiKey"));
    let api_key_id = if first.is_empty() {
        str(record.get("api_key"))
    } else {
        first
    };
    if api_key_id.is_empty() {
        return Err(CliError::new(
            exit::AUTH,
            "Z.ai returned an API key record without an id.",
        ));
    }
    let copied = http::request_envelope(
        "GET",
        &format!("{keys_url}/copy/{}", encode(&api_key_id)),
        authed,
        None,
        AUTH_MS,
        "API key secret copy",
        exit::AUTH,
    )?;
    let first = str(copied.get("secretKey"));
    let secret = if first.is_empty() {
        str(copied.get("secret_key"))
    } else {
        first
    };
    if secret.is_empty() {
        return Err(CliError::new(
            exit::AUTH,
            "Z.ai returned no secret for the API key.",
        ));
    }
    Ok(format!("{api_key_id}.{secret}"))
}

/// Mint (or reuse) the durable key.
pub fn mint_key(token: &str, config: &Config, progress: &dyn Fn(&str)) -> Result<Minted, CliError> {
    if token.is_empty() {
        return Err(CliError::new(
            exit::AUTH,
            "Cannot provision a key without an OAuth access token.",
        ));
    }
    progress("Signing in to the Z.ai business API");
    let biz_token = biz_login(token, config)?;
    let bearer = format!("Bearer {biz_token}");
    let authed = [("Authorization", bearer.as_str())];
    progress("Looking up your organization and project");
    let (keys_url, organization_id, project_id) = keys_url_of(config, &authed)?;
    let (record, created) = find_or_create_key(config, &authed, &keys_url, progress)?;
    progress("Fetching the key secret");
    let api_key = secret_of(&authed, &keys_url, &record)?;
    Ok(Minted {
        api_key,
        key_name: config.key_name.clone(),
        created,
        organization_id,
        project_id,
    })
}
