//! What a Claude account is to Claude Code: the block that it keeps in its config file, and the plan.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::exchange::Issued;
use super::http::{self, CALL, Request};
use super::login::Login;
use super::{ClientId, Fault, Urls, row};
use crate::model::credentials::parse_login;
use crate::model::time::whole_ms;

/// The beta under which the account is told to a sign-in.
const BETA: &str = "oauth-2025-04-20";
/// Where a profile names the kind of the plan.
const PLAN: &str = "/organization/organization_type";

/// Beside the tokens of a Claude account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claude {
    /// `oauthAccount`, which names the person and the organisation by their ids.
    pub identity: Value,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
}

/// Ask whose account `access_token` is of: its address, and what Claude Code has to know.
///
/// # Errors
///
/// Anthropic does not say.
pub fn told(profile_url: &str, access_token: &str) -> Result<(String, Claude), Fault> {
    let bearer = format!("Bearer {access_token}");
    let headers = [("authorization", &*bearer), ("anthropic-beta", BETA)];
    let reply = http::send(&Request::get(profile_url, &headers), CALL)?;
    let profile = reply.json().filter(|_| reply.ok());
    let account = profile.as_ref().and_then(of);
    account.ok_or_else(|| {
        let status = reply.status;
        Fault::Later(format!(
            "Anthropic did not say whose account this is (HTTP {status}). Try again."
        ))
    })
}

pub(super) fn whose(urls: &Urls, issued: &Issued) -> Result<(String, Claude), Fault> {
    let token = issued.tokens.access_token.as_deref().unwrap_or_default();
    told(urls.user.as_deref().unwrap_or_default(), token)
}

/// `login` with the plan that its account has by now. `None`: it says so already, or nobody knows.
#[must_use]
pub fn with_the_plan_of_now(login: &Login) -> Option<Login> {
    let known = login.claude.as_ref()?;
    let usual = row(&login.company)?.urls(None);
    let is_usual = usual.token == login.token_url;
    let urls = if is_usual {
        usual
    } else {
        usual.at(&login.token_url)
    };
    let (_, claude) = told(&urls.user?, &login.access_token).ok()?;
    let ids =
        |of: &Claude| ["accountUuid", "organizationUuid"].map(|id| of.identity.get(id).cloned());
    let is_its_own = ids(known) == ids(&claude);
    (is_its_own && *known != claude).then(|| Login {
        claude: Some(claude),
        ..login.clone()
    })
}

/// What a profile says of the account. Without both ids it is nobody's.
fn of(profile: &Value) -> Option<(String, Claude)> {
    let text = |at: &str| profile.pointer(at).and_then(Value::as_str);
    let id = |at: &str| text(at).filter(|id| !id.is_empty());
    let email = text("/account/email").unwrap_or_default();
    let tier = text("/organization/rate_limit_tier");
    let identity = json!({
        "accountUuid": id("/account/uuid")?,
        "emailAddress": email,
        "organizationUuid": id("/organization/uuid")?,
        "organizationName": text("/organization/name"),
        "displayName": text("/account/display_name"),
        "organizationType": text(PLAN),
        "organizationRateLimitTier": tier,
    });
    let claude = Claude {
        identity,
        subscription_type: subscription(profile).map(str::to_owned),
        rate_limit_tier: tier.map(str::to_owned),
    };
    Some((email.to_owned(), claude))
}

/// The plan in the words of Claude Code's own login.
fn subscription(profile: &Value) -> Option<&'static str> {
    let kind = profile.pointer(PLAN);
    let kind = kind.and_then(Value::as_str).unwrap_or_default();
    let of_team = ["enterprise", "team"];
    let of_team = of_team.into_iter().find(|name| kind.contains(name));
    let has = |at: &str| profile.pointer(at).and_then(Value::as_bool) == Some(true);
    of_team
        .or_else(|| has("/account/has_claude_max").then_some("max"))
        .or_else(|| has("/account/has_claude_pro").then_some("pro"))
}

/// The login that Claude Code kept by itself, with the block that says whose it is, as one of ours.
#[must_use]
pub fn from_claude_code(text: &str, identity: Option<Value>) -> Option<Login> {
    let old = parse_login(text)?;
    let row = row("anthropic")?;
    let ClientId::Printed(client) = row.client else {
        return None;
    };
    let identity = identity.unwrap_or_default();
    let account = identity.get("emailAddress").and_then(Value::as_str);
    let scopes = old.blob.pointer("/claudeAiOauth/scopes");
    let scopes = scopes.and_then(Value::as_array).into_iter().flatten();
    let scopes: Vec<_> = scopes.filter_map(Value::as_str).collect();
    Some(Login {
        company: row.name.to_owned(),
        access_token: old.access_token,
        refresh_token: old.refresh_token,
        expires_at_ms: old.expires_at_ms.map(whole),
        client_id: client.to_owned(),
        client_secret: None,
        account: account.map(str::to_owned),
        site: row.issuer.to_owned(),
        token_url: row.urls(None).token,
        api_base: row.api_base.to_owned(),
        scope: Some(scopes.join(" ")),
        redirect_uri: None,
        host_id: None,
        key: None,
        nonce: None,
        ends_at_ms: old.refresh_expires_at_ms.map(whole),
        claude: Some(Claude {
            identity,
            subscription_type: old.subscription_type,
            rate_limit_tier: old.rate_limit_tier,
        }),
    })
}

fn whole(ms: f64) -> i64 {
    i64::try_from(whole_ms(ms)).unwrap_or(i64::MAX)
}
