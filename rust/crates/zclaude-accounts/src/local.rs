//! Your own model servers as profiles: anything that answers Anthropic's Messages
//! API. A local profile is never an account a session runs on: it cannot be
//! launched, made the active account, pinned to a folder or chosen by Auto. It is
//! one model on one server, and the class of Claude model it stands in for.

use std::net::IpAddr;

use serde_json::Value;
use zclaude_core::registry::CLASS_ORDER;

/// What a server stands in for when nobody chose: the work subagents ask for.
pub const DEFAULT_EQUIVALENT: &str = "sonnet";
pub const NETWORKS: [(&str, &str); 4] = [
    ("machine", "this machine"),
    ("lan", "LAN"),
    ("vpn", "VPN"),
    ("internet", "internet"),
];

/// The class a person typed, or a usage error naming the four.
pub fn parse_equivalent(
    value: Option<&str>,
) -> Result<Option<String>, zclaude_core::cli::CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let key = value.trim().to_lowercase();
    if !CLASS_ORDER.contains(&key.as_str()) {
        return Err(
            zclaude_core::cli::CliError::usage(format!("\"{value}\" is not a class.")).with_hint(
                format!("One of: {} (lowest to highest).", CLASS_ORDER.join(", ")),
            ),
        );
    }
    Ok(Some(key))
}

/// The URL a server is reached at: http(s), no trailing slashes, no path past the base.
pub fn server_url(raw: &str) -> Result<String, zclaude_core::cli::CliError> {
    let trimmed = raw.trim();
    let trailing = trimmed.trim_end_matches('/');
    if trailing.len() != trimmed.len() {
        return server_url(trailing);
    }
    let parsed = url::Url::parse(trimmed)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"));
    match parsed {
        Some(parsed) => {
            let mut out = parsed.to_string();
            while out.ends_with('/') {
                out.pop();
            }
            Ok(out)
        }
        None => Err(zclaude_core::cli::CliError::usage(
            "A local profile needs --url, such as http://ml.lan:8003.",
        )),
    }
}

fn network_of_v4(address: &str) -> &'static str {
    let mut parts = address.split('.').map(|p| p.parse::<u8>().unwrap_or(255));
    let a = parts.next().unwrap_or(255);
    let b = parts.next().unwrap_or(255);
    if a == 127 {
        return "machine";
    }
    if a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
    {
        return "lan";
    }
    if a == 100 && (64..=127).contains(&b) {
        return "vpn";
    }
    "internet"
}

/// Where an address is. 100.64.0.0/10 is carrier-grade NAT space, which is what
/// Tailscale, Headscale and most mesh VPNs hand out, so an address there reached
/// from this machine is a VPN peer.
#[must_use]
pub fn network_of(address: &str) -> &'static str {
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => network_of_v4(&v4.to_string()),
        Ok(IpAddr::V6(v6)) => {
            let lower = v6.to_string().to_lowercase();
            // Loopback in any spelling: the URL parser compresses it.
            if lower == "::1" {
                return "machine";
            }
            // An IPv4 address written as IPv6 is classed as the IPv4 address.
            if let Some(mapped) = lower.strip_prefix("::ffff:")
                && mapped.parse::<std::net::Ipv4Addr>().is_ok()
            {
                return network_of_v4(mapped);
            }
            // Tailscale's range sits inside the private fc00::/7, so it is checked first.
            if lower.starts_with("fd7a:115c:a1e0:") {
                return "vpn";
            }
            let tail = lower.trim_start_matches(':');
            if tail.starts_with("fc")
                || tail.starts_with("fd")
                || tail.starts_with("fe8")
                || tail.starts_with("fe9")
                || tail.starts_with("fea")
                || tail.starts_with("feb")
            {
                return "lan";
            }
            "internet"
        }
        Err(_) => "internet",
    }
}

/// How a network reads after the word "local".
#[must_use]
pub fn describe_network(network: &str) -> String {
    if network == "internet" {
        return "over the internet".to_owned();
    }
    let label = NETWORKS
        .iter()
        .find(|(key, _)| *key == network)
        .map_or(network, |(_, label)| *label);
    format!("local ({label})")
}

/// "qwen3.6-35b-a3b as sonnet (131072 tokens, tools)", for a listing.
#[must_use]
pub fn describe_model(model: &Value, equivalent: &str) -> String {
    let Some(id) = model.get("id").and_then(Value::as_str) else {
        return "no model".to_owned();
    };
    let window = model.get("contextWindow").and_then(Value::as_u64);
    let tools = model.get("tools") == Some(&Value::Bool(true));
    let notes: Vec<String> = [
        window.map(|w| format!("{w} tokens")),
        Some(if tools {
            "tools".to_owned()
        } else {
            "no tools".to_owned()
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!("{id} as {equivalent} ({})", notes.join(", "))
}

/// The classes a server of this equivalence answers, as a phrase.
fn answered_phrase(equivalent: &str) -> String {
    let klass = CLASS_ORDER
        .iter()
        .find(|c| **c == equivalent)
        .copied()
        .unwrap_or(DEFAULT_EQUIVALENT);
    let answered: Vec<&str> = CLASS_ORDER
        .iter()
        .take(
            CLASS_ORDER
                .iter()
                .position(|c| *c == klass)
                .map_or(1, |p| p + 1),
        )
        .copied()
        .collect();
    let mut answered = answered;
    answered.reverse();
    if answered.len() == 1 {
        return format!("{}-class", answered.first().copied().unwrap_or_default());
    }
    let last = answered.last().copied().unwrap_or_default();
    let head: Vec<String> = answered
        .iter()
        .take(answered.len().saturating_sub(1))
        .map(|c| format!("{c}-"))
        .collect();
    format!("{} and {last}-class", head.join(", "))
}

/// Why a local profile cannot be used the way someone asked, said the same way everywhere.
#[must_use]
pub fn not_primary(
    name: &str,
    what: &str,
    equivalent: Option<&str>,
) -> zclaude_core::cli::CliError {
    let klass = equivalent
        .filter(|e| CLASS_ORDER.contains(e))
        .unwrap_or(DEFAULT_EQUIVALENT);
    zclaude_core::cli::CliError::usage(format!(
        "\"{name}\" is a local model server, so it cannot {what}."
    ))
    .with_hint(format!(
        "It answers {} work for your sessions through the router (`zclaude router on`); the main agent stays on Claude.",
        answered_phrase(klass)
    ))
}

/// A model the server serves, as `/v1/models` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub id: String,
    pub context_window: Option<u64>,
}

/// The served model a profile is for: the one named, or the only one served.
/// `None` when several are served and none was named, which the caller asks about.
pub fn choose_model<'a>(
    served: &'a [Served],
    wanted: Option<&str>,
) -> Result<&'a Served, Option<&'a [Served]>> {
    if let Some(wanted) = wanted {
        return served.iter().find(|one| one.id == wanted).ok_or(None);
    }
    match served {
        [only] => Ok(only),
        _ => Err(Some(served)),
    }
}

/// A model as the registry keeps it.
#[must_use]
pub fn model_json(id: &str, context_window: Option<u64>, tools: bool) -> Value {
    serde_json::json!({ "id": id, "contextWindow": context_window, "tools": tools })
}
