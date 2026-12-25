//! `cdeck account show <name>`: one profile in detail. Where an Anthropic
//! profile's login lives and whose it is, what Claude Code itself says about it,
//! and for a local server where it is and what tiers it answers.

use crate::model::cli::{self, Stream, Style};
use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Profile;

use crate::accounts::create::server_fields;
use crate::accounts::list::{binding_summary, describe_share, usage_key};
use crate::accounts::local::{describe_model, describe_network};
use crate::accounts::probe::probe;
use crate::accounts::share::detached_shares;
use crate::model::keychain::Keychain;

/// The whole profile as `account show --json` prints it.
#[must_use]
pub fn payload(
    profile: &Profile,
    home: &Home,
    env: &Env,
    security: &impl Security,
    kc: &impl Keychain,
    auth: Option<&serde_json::Value>,
) -> serde_json::Value {
    use serde_json::json;
    if let Some(fields) = server_fields(profile) {
        let out = json!({
            "name": profile.name,
            "provider": profile.provider,
            "primary": false,
            "url": fields.get("url"),
            "network": fields.get("network"),
            "local": fields.get("local"),
            "model": fields.get("model"),
            "standIn": fields.get("standIn"),
            "createdAt": profile.created_at,
            "roles": crate::model::roles::to_value(&profile.roles),
            "locked": crate::accounts::list::lock_view(
                profile,
                &probe(profile, home, env, security, kc),
                &crate::model::renew_state::RenewState::read(home),
                home,
            ),
        });
        return crate::accounts::list::with_harness(out, profile);
    }
    let probed = probe(profile, home, env, security, kc);
    let dir = profile.dir().unwrap_or_default();
    let zai = probed.key.as_ref().map(|key| {
        json!({
            "source": key.source,
            "key": cli::mask(&key.api_key),
            "email": (!key.email.is_empty()).then_some(key.email.as_str()),
        })
    });
    let created_at = profile.created_at.clone();
    let mut out = json!({
        "name": profile.name,
        "provider": profile.provider,
        "dir": profile.dir(),
        "share": profile.share().map(|(config, history)| json!({ "config": config, "history": history })),
        "createdAt": created_at,
        "credentialService": probed.service,
        "credential": probed.credential.as_str(),
        "identity": probed.identity,
        "binding": binding_summary(profile, probed.identity.as_ref()),
        "detachedShares": detached_shares(dir, profile.share().unwrap_or((true, true))),
        "key": zai,
        "authStatus": auth.cloned().unwrap_or(serde_json::Value::Null),
        "accountKey": usage_key(profile, probed.identity.as_ref()),
        "roles": crate::model::roles::to_value(&profile.roles),
        "locked": crate::accounts::list::lock_view(
            profile,
            &probed,
            &crate::model::renew_state::RenewState::read(home),
            home,
        ),
        "account": crate::accounts::list::signed_in_text(&probed, profile, home),
    });
    // What only an account that serves models says of itself.
    if profile.is_model_account()
        && let Some(out) = out.as_object_mut()
    {
        out.insert("detachedShares".to_owned(), json!([]));
        out.insert("asked".to_owned(), json!(profile.asked));
        out.insert("limits".to_owned(), json!(profile.limits));
        out.insert("endpoint".to_owned(), json!(profile.endpoint));
        if let Some(way) = profile.auth {
            out.insert("auth".to_owned(), way.as_str().into());
        }
    }
    crate::accounts::list::with_harness(out, profile)
}

/// The text form: one labelled line per fact.
pub fn print(payload: &serde_json::Value) {
    let lines = if payload.get("provider").and_then(serde_json::Value::as_str) == Some("local") {
        local_lines(payload)
    } else {
        login_lines(payload)
    };
    cli::out(&lines.join("\n"));
}

fn grey(text: &str) -> String {
    cli::paint(text, Style::Grey, Stream::Stdout)
}

fn label(text: &str) -> String {
    grey(&pad(text, 16))
}

fn text(payload: &serde_json::Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// A local model server: where it is and what tiers it answers.
fn local_lines(payload: &serde_json::Value) -> Vec<String> {
    let stand_in = text(payload, "standIn");
    let mut lines = vec![
        format!("{}{}", label("profile"), text(payload, "name")),
        format!(
            "{}local model server {}",
            label("provider"),
            grey("(for the router, and for sessions on cdeck's own harness)")
        ),
        format!("{}{}", label("url"), text(payload, "url")),
        format!(
            "{}{}",
            label("network"),
            describe_network(&text(payload, "network"))
        ),
        format!(
            "{}{}",
            label("model"),
            describe_model(
                payload.get("model").unwrap_or(&serde_json::Value::Null),
                &stand_in
            )
        ),
        format!(
            "{}{} requests and every weaker tier, where the route table sends them",
            label("answers"),
            stand_in
        ),
        roles_line(payload, "local"),
    ];
    if let Some(lock) = payload.get("locked").filter(|l| l.is_object()) {
        lines.push(format!(
            "{}{}",
            label("locked"),
            crate::accounts::list::describe_lock(lock, crate::model::time::now_js())
        ));
    }
    lines
}

/// An Anthropic or Z.ai profile: where its login lives and whose it is.
fn login_lines(payload: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    let name = text(payload, "name");
    let id = text(payload, "provider");
    let driver = crate::providers::ProviderId::parse(&id).map(crate::providers::driver);
    let provider = match id.as_str() {
        "zai" => "Z.ai GLM Coding Plan",
        "anthropic" => "Anthropic account",
        _ => driver.map_or(id.as_str(), |driver| driver.label()),
    };
    let on_its_own = !text(payload, "dir").is_empty();
    let share = payload.get("share");
    let mut lines = vec![
        format!("{}{name}", label("profile")),
        format!("{}{provider}", label("provider")),
    ];
    if on_its_own {
        lines.push(format!("{}{}", label("config dir"), text(payload, "dir")));
        lines.push(format!(
            "{}{}",
            label("shares"),
            describe_share((
                share.and_then(|s| s.get("config")) != Some(&Value::Bool(false)),
                share.and_then(|s| s.get("history")) != Some(&Value::Bool(false)),
            ))
        ));
    } else {
        lines.extend(model_account_lines(payload));
    }
    if let Some(lock) = payload.get("locked").filter(|l| l.is_object()) {
        lines.push(format!(
            "{}{}",
            label("locked"),
            crate::accounts::list::describe_lock(lock, crate::model::time::now_js())
        ));
    }
    let identity = payload.get("identity");
    lines.push(roles_line(payload, &text(payload, "provider")));
    lines.extend(harness_line(payload));
    if id == "anthropic" {
        lines.extend(anthropic_login_lines(payload, identity));
    }
    if let Some(organization) = identity
        .and_then(|i| i.get("organization"))
        .and_then(Value::as_str)
    {
        lines.push(format!("{}{organization}", label("organization")));
    }
    let binding = payload.get("binding");
    if let Some(bound) = binding
        .and_then(|b| b.get("boundTo"))
        .and_then(Value::as_str)
    {
        lines.push(format!("{}{bound}", label("is for")));
    }
    if binding.and_then(|b| b.get("state")).and_then(Value::as_str) == Some("drifted") {
        lines.push(format!(
            "{}{}",
            label(""),
            grey(&format!(
                "signed in to the wrong account, so it is not used; `cdeck account login {name}`"
            ))
        ));
    }
    if let Some(key) = payload.get("key").filter(|k| k.is_object()) {
        let source = key
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let masked = key.get("key").and_then(Value::as_str).unwrap_or_default();
        let who = key
            .get("email")
            .and_then(Value::as_str)
            .map(|e| format!(" · {e}"))
            .unwrap_or_default();
        lines.push(format!(
            "{}{source} {masked}{who}",
            label(if id == "zai" { "z.ai key" } else { "key" })
        ));
    }
    let detached: Vec<&str> = payload
        .get("detachedShares")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !detached.is_empty() {
        lines.push(format!(
            "{}{} {}",
            label("detached"),
            detached.join(", "),
            grey("(no longer shared; run `cdeck account check --fix`)")
        ));
    }
    if let Some(auth) = payload.get("authStatus").filter(|a| a.is_object()) {
        lines.push(format!(
            "{}{}",
            label("claude auth"),
            claude_auth_line(auth)
        ));
    }
    lines
}

/// An account that only serves models: what lets it in, where, and how it is paid for.
fn model_account_lines(payload: &serde_json::Value) -> Vec<String> {
    use serde_json::Value;
    let mut lines = vec![format!("{}{}", label("account"), text(payload, "account"))];
    let endpoint = text(payload, "endpoint");
    if !endpoint.is_empty() {
        lines.push(format!("{}{endpoint}", label("address")));
    }
    if let Some(limits) = payload.get("limits").and_then(Value::as_object) {
        let said: Vec<String> = limits
            .iter()
            .map(|(name, value)| match value.as_str() {
                Some(text) => format!("{name} {text}"),
                None => format!("{name} {value}"),
            })
            .collect();
        lines.push(format!("{}{}", label("limits"), said.join(", ")));
    }
    lines
}

/// What its sessions run on, where that was chosen.
fn harness_line(payload: &serde_json::Value) -> Option<String> {
    let harness = text(payload, "harness");
    (!harness.is_empty()).then(|| format!("{}{harness}", label("runs on")))
}

/// What the router may give it.
fn roles_line(payload: &serde_json::Value, kind: &str) -> String {
    format!(
        "{}{}",
        label("roles"),
        crate::accounts::roles::describe(payload.get("roles"), kind)
    )
}

/// Where an Anthropic profile's login lives, and whose it is.
fn anthropic_login_lines(
    payload: &serde_json::Value,
    identity: Option<&serde_json::Value>,
) -> Vec<String> {
    use serde_json::Value;
    let credential = text(payload, "credential");
    let mut lines = vec![format!(
        "{}{} {}",
        label("credential"),
        credential,
        grey(&format!("(service {})", text(payload, "credentialService")))
    )];
    let signed = match identity
        .and_then(|i| i.get("email"))
        .and_then(Value::as_str)
    {
        Some(email) => format!("{}{email}", label("signed in as")),
        None => format!(
            "{}{}",
            label("signed in"),
            match credential.as_str() {
                "keychain" | "file" => format!("signed in ({credential})"),
                "unknown" => "unknown (keychain locked?)".to_owned(),
                // No login here: the row's own text, which says where to sign in.
                _ => text(payload, "account"),
            }
        ),
    };
    lines.push(signed);
    lines
}

/// What `claude auth status` says, on one line.
fn claude_auth_line(auth: &serde_json::Value) -> String {
    use serde_json::Value;
    if auth.get("loggedIn") != Some(&Value::Bool(true)) {
        return "signed out".to_owned();
    }
    let who = auth
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or("signed in")
        .to_owned();
    match auth.get("subscriptionType").and_then(Value::as_str) {
        Some(plan) => format!("{who} ({plan})"),
        None => who,
    }
}

fn pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - len))
    }
}
