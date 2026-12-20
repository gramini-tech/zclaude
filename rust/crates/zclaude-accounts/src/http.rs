//! One blocking HTTP call, with a timeout and errors that name the host and
//! never the credential. Every failure carries an exit code's worth of meaning:
//! the caller decides whether it is a network error (6) or an authentication one (4).

use std::time::Duration;

use serde_json::Value;
use zclaude_core::cli::CliError;

const NETWORK_HINT: &str =
    "Check DNS, proxy or firewall settings. The service must be reachable from this machine.";

/// What came back. `json` is `Null` when the body was not JSON.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub text: String,
    pub json: Value,
    pub ok: bool,
}

fn host(url: &str) -> String {
    url::Url::parse(url).ok().map_or_else(
        || url.to_owned(),
        |parsed| {
            parsed
                .host_str()
                .map_or_else(|| parsed.to_string(), std::borrow::ToOwned::to_owned)
        },
    )
}

fn summarize(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    format!(": {}", flat.chars().take(200).collect::<String>())
}

/// Perform a request. Never fails on a non-2xx status; callers decide what each
/// status means. Fails with a network error (exit 6) when the call could not complete.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<Response, CliError> {
    let client = reqwest::blocking::Client::builder()
        .build()
        .map_err(|e| network(url, &e.to_string()))?;
    let mut call = client.request(
        reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET),
        url,
    );
    for (name, value) in headers {
        call = call.header(*name, *value);
    }
    if let Some(body) = body {
        call = call
            .header("content-type", "application/json")
            .body(body.to_owned());
    }
    let response = call.timeout(timeout).send();
    let response = match response {
        Ok(response) => response,
        Err(error) => return Err(network(url, &error.to_string())),
    };
    let status = response.status().as_u16();
    let ok = response.status().is_success();
    let text = response.text().unwrap_or_default();
    let json = serde_json::from_str(text.trim()).unwrap_or(Value::Null);
    Ok(Response {
        status,
        text,
        json,
        ok,
    })
}

fn network(url: &str, detail: &str) -> CliError {
    CliError::new(
        zclaude_core::cli::exit::NETWORK,
        format!("Could not reach {} ({detail})", host(url)),
    )
    .with_hint(NETWORK_HINT)
}

/// The status line of a failed envelope call, as Node's `HttpError` prints it.
#[must_use]
pub fn http_error(method: &str, url: &str, response: &Response, code: i32) -> CliError {
    CliError::new(
        code,
        format!(
            "{method} {} returned HTTP {}{}",
            host(url),
            response.status,
            summarize(&response.text)
        ),
    )
}

/// The `data` of a Z.ai envelope endpoint (`{code, msg, data}`), or the whole body
/// when it has no `data`. Non-2xx or a failing envelope fails with `code`.
pub fn request_envelope(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
    timeout: Duration,
    operation: &str,
    code: i32,
) -> Result<Value, CliError> {
    let body = body.map(Value::to_string);
    let response = request(method, url, headers, body.as_deref(), timeout)?;
    if !response.ok {
        return Err(http_error(method, url, &response, code));
    }
    if !response.json.is_object() {
        return Err(CliError::new(
            code,
            format!("{operation}: {} returned a non-JSON response", host(url)),
        ));
    }
    let succeeded = response.json.get("success") != Some(&Value::Bool(false))
        && response
            .json
            .get("code")
            .filter(|c| !c.is_null())
            .is_none_or(|c| {
                matches!(c, Value::Number(n) if n.as_i64() == Some(0) || n.as_i64() == Some(200))
                    || matches!(c.as_str(), Some("0" | "200"))
            });
    if !succeeded {
        let msg = response
            .json
            .get("msg")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(
                || {
                    format!(
                        "code {}",
                        response
                            .json
                            .get("code")
                            .map_or("null".into(), Value::to_string)
                    )
                },
                str::to_owned,
            );
        return Err(CliError::new(code, format!("{operation} failed: {msg}")));
    }
    Ok(response
        .json
        .get("data")
        .cloned()
        .unwrap_or_else(|| response.json.clone()))
}

/// The access token's lifetime as an `Authorization: Bearer` header.
#[must_use]
pub fn bearer(token: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {token}"))
}
