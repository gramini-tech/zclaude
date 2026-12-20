//! Z.ai's authorization-code request and the shapes its answer comes back in: a
//! `zcode://` redirect, any URL carrying `code` and `state`, a `code#state`
//! pair, or a bare code. The state, when present, must match the one we generated.

use crate::model::cli::{CliError, exit};
use getrandom::fill;
use url::Url;

use super::Config;

/// A random 32-byte state, as hex.
#[must_use]
pub fn generate_state() -> String {
    let mut bytes = [0u8; 32];
    let _ = fill(&mut bytes);
    crate::model::paths::hex(&bytes)
}

/// The authorization page, with our state and redirect.
pub fn build_authorize_url(state: &str, config: &Config) -> Result<String, CliError> {
    let mut url = Url::parse(&config.authorize_url)
        .map_err(|_| CliError::internal("ZAI_OAUTH_AUTHORIZE_URL is not a URL"))?;
    url.query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &config.redirect_uri)
        .append_pair("state", state);
    Ok(url.to_string())
}

/// Strip control characters so a hostile `error_description` cannot mangle the terminal.
#[must_use]
pub fn clean_message(value: &str) -> String {
    value
        .chars()
        .take(300)
        .map(|c| {
            let code = c as u32;
            if code < 32 || (127..=159).contains(&code) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn auth(message: impl Into<String>, hint: impl Into<String>) -> CliError {
    CliError::new(exit::AUTH, message).with_hint(hint)
}

fn from_params(pairs: &[(String, String)], source: &str) -> Result<(String, String), CliError> {
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if let Some(failure) = get("error_description")
        .or_else(|| get("error"))
        .filter(|f| !f.is_empty())
    {
        return Err(auth(
            format!("Z.ai authorization failed: {}", clean_message(&failure)),
            "Start the login again and approve the request in the browser.",
        ));
    }
    let code = get("code")
        .or_else(|| get("authCode"))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let state = get("state").unwrap_or_default().trim().to_owned();
    if code.is_empty() {
        return Err(auth(
            format!("The pasted {source} does not contain an authorization code."),
            "Paste the full zcode://zai-auth/callback?code=... URL or just the code.",
        ));
    }
    Ok((code, state))
}

/// The code and state of what the browser handed back. `Ok(None)` when nothing was provided.
pub fn parse_callback(
    input: &str,
    expected_state: &str,
) -> Result<Option<(String, String)>, CliError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let (code, state) = if raw.contains("://") {
        let url = Url::parse(raw).map_err(|_| {
            auth(
                "The pasted callback is not a valid URL.",
                "Paste the full zcode://zai-auth/callback?code=... URL or just the code.",
            )
        })?;
        if url.scheme() == "zcode" {
            let path = format!("/{}", url.path().trim_matches('/'));
            if path != "/callback" || url.host_str() != Some("zai-auth") {
                return Err(auth(
                    "The pasted URL is not the Z.ai zcode://zai-auth/callback redirect.",
                    "Paste the full zcode://zai-auth/callback?code=... URL or just the code.",
                ));
            }
        }
        let mut pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let has = |key: &str| pairs.iter().any(|(k, _)| k == key);
        if !has("code")
            && !has("error")
            && url.fragment().is_some_and(|f| !f.is_empty())
            && let Some(fragment) = url.fragment()
        {
            pairs = Url::parse(&format!("http://x/?{fragment}"))
                .map(|u| {
                    u.query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect()
                })
                .unwrap_or(pairs);
        }
        from_params(&pairs, "URL")?
    } else if raw.contains('=') {
        let pairs: Vec<(String, String)> = form_pairs(raw);
        from_params(&pairs, "text")?
    } else if let Some(index) = raw.find('#') {
        (
            raw[..index].trim().to_owned(),
            raw[index + 1..].trim().to_owned(),
        )
    } else {
        (raw.to_owned(), String::new())
    };
    if code.is_empty() {
        return Err(auth(
            "No authorization code found in the pasted text.",
            "Paste the code again.",
        ));
    }
    if !state.is_empty() && state != expected_state {
        return Err(auth(
            "OAuth state mismatch: the callback belongs to a different login attempt.",
            "Start `zclaude account login` again and use the URL from that browser window.",
        ));
    }
    let state = if state.is_empty() {
        expected_state.to_owned()
    } else {
        state
    };
    Ok(Some((code, state)))
}

fn form_pairs(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            Some((unescape(key), unescape(value)))
        })
        .collect()
}

/// `URLSearchParams`' plus-as-space and percent decoding.
fn unescape(text: &str) -> String {
    let replaced = text.replace('+', " ");
    let bytes = replaced.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let Some(hex) = replaced.get(index + 1..index + 3)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
