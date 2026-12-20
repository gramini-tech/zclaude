//! Asking a local model server what it serves, whether it parses tool calls, and
//! where it is (this machine, the LAN, a VPN or the internet).

use std::net::ToSocketAddrs as _;
use std::time::Duration;

use crate::model::cli::CliError;
use serde_json::Value;

use crate::accounts::http;
use crate::accounts::local::Served;

/// The request timeouts of a local server probe.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub models: Duration,
    pub tool_use: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        timeouts()
    }
}

/// Where a server is, from its URL: the host's addresses, the most distant one
/// deciding (a name that resolves to a LAN address and a public one is not kept
/// on the LAN).
pub fn locate(url: &str) -> Result<(&'static str, Vec<String>), CliError> {
    let parsed = url::Url::parse(url)
        .map_err(|_| CliError::usage("A local profile needs --url, such as http://ml.lan:8003."))?;
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_matches(|c| c == '[' || c == ']')
        .to_owned();
    let addresses: Vec<String> = if host.parse::<std::net::IpAddr>().is_ok() {
        vec![host.clone()]
    } else {
        (host.as_str(), parsed.port_or_known_default().unwrap_or(80))
            .to_socket_addrs()
            .map(|iter| iter.map(|socket| socket.ip().to_string()).collect())
            .unwrap_or_default()
    };
    if addresses.is_empty() {
        return Err(CliError::usage(format!(
            "{host} does not resolve from here. Is the VPN up?"
        )));
    }
    let order = ["machine", "lan", "vpn", "internet"];
    let network = addresses
        .iter()
        .map(|a| crate::accounts::local::network_of(a))
        .max_by_key(|n| order.iter().position(|o| o == n).unwrap_or(0))
        .unwrap_or("internet");
    Ok((network, addresses))
}

/// The model list, from the OpenAI-shaped `/v1/models` every vLLM serves.
pub fn list_models(url: &str, timeouts: &Timeouts) -> Result<Vec<Served>, String> {
    let response = http::request(
        "GET",
        &format!("{url}/v1/models"),
        &[],
        None,
        timeouts.models,
    )
    .map_err(|e| e.message)?;
    if !response.ok {
        let models = format!("{url}/v1/models");
        return Err(format!("{models} answered {}", response.status));
    }
    let _ = response.text.clone();
    Ok(response
        .json
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|one| {
            let id = one.get("id").and_then(Value::as_str)?;
            Some(Served {
                id: id.to_owned(),
                context_window: one
                    .get("max_model_len")
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 0),
            })
        })
        .collect())
}

/// Everything a local profile records about its model, as the registry keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    pub id: String,
    pub context_window: Option<u64>,
    pub tools: bool,
    pub tools_detail: Option<String>,
}

/// Whether a tool call comes back as a tool call: one small request with one tool.
/// A `tool_use` block is yes; vLLM's "auto tool choice requires" is no.
pub fn inspect_model(
    url: &str,
    model: &Served,
    timeouts: &Timeouts,
) -> Result<Inspected, CliError> {
    let body = serde_json::json!({
        "model": model.id,
        "max_tokens": 256,
        "tools": [{
            "name": "read_file",
            "description": "Read a file from disk",
            "input_schema": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] },
        }],
        "messages": [{ "role": "user", "content": "Call read_file on /etc/hostname. Reply only with the tool call." }],
    });
    let response = http::request(
        "POST",
        &format!("{url}/v1/messages"),
        &[
            ("content-type", "application/json"),
            ("anthropic-version", "2023-06-01"),
        ],
        Some(&body.to_string()),
        timeouts.tool_use,
    )?;
    let inspected = |tools: bool, tools_detail: Option<String>| Inspected {
        id: model.id.clone(),
        context_window: model.context_window,
        tools,
        tools_detail,
    };
    if !response.ok {
        let mut detail = response.text.clone();
        detail.truncate(200);
        return Ok(inspected(
            false,
            Some(format!("answered {}: {detail}", response.status)),
        ));
    }
    if !response.json.is_object() {
        return Ok(inspected(false, Some("the reply was not JSON".to_owned())));
    }
    let called = response
        .json
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type") == Some(&Value::String("tool_use".into())))
        });
    Ok(if called {
        inspected(true, None)
    } else {
        inspected(false, Some("the model answered in text instead".to_owned()))
    })
}

/// The default timeouts, for a caller that has none.
#[must_use]
pub const fn timeouts() -> Timeouts {
    Timeouts {
        models: Duration::from_secs(10),
        tool_use: Duration::from_secs(120),
    }
}
