//! The service that signs people in for an MCP server, as it describes itself.

use serde_json::Value;
use url::Url;

use crate::accounts::oauth::Fault;
use crate::accounts::oauth::http::{CALL, Request, send};

/// The right to stay signed in without the person.
const OFFLINE: &str = "offline_access";

/// Where one signs in, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Door {
    /// The server as it names itself, sign for sign: a slash more is another server to some.
    pub resource: String,
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    /// Where a program makes itself known that nobody has registered.
    pub register: Option<String>,
    pub revoke: Option<String>,
    /// The rights to ask for.
    pub scope: Option<String>,
    /// It names itself in every answer.
    pub is_named: bool,
    /// A client's secret goes in the header, since it is not taken in the form.
    pub is_basic: bool,
}

impl Door {
    /// The door to `resource` that `known` describes, for the rights `wanted`.
    pub fn of(
        known: &Value,
        issuer: &str,
        resource: String,
        wanted: Option<String>,
    ) -> Result<Self, Fault> {
        let needed = |name: &str| {
            text(known, name)
                .ok_or_else(|| Fault::Later(format!("{issuer} does not say its {name}.")))
                .and_then(guarded)
        };
        let optional = |name: &str| text(known, name).map(guarded).transpose();
        let ways = list(known, "token_endpoint_auth_methods_supported");
        let lasting = list(known, "scopes_supported").contains(&OFFLINE.to_owned());
        Ok(Self {
            resource,
            issuer: issuer.to_owned(),
            authorize: needed("authorization_endpoint")?,
            token: needed("token_endpoint")?,
            register: optional("registration_endpoint")?,
            revoke: optional("revocation_endpoint")?,
            scope: match wanted {
                Some(wanted) if lasting => Some(with_scope(&wanted, OFFLINE)),
                wanted => wanted,
            },
            is_named: known.get("authorization_response_iss_parameter_supported")
                == Some(&Value::Bool(true)),
            is_basic: !ways.contains(&"client_secret_post".to_owned()),
        })
    }
}

/// `scope` with the rights of `more` that it does not have.
#[must_use]
pub fn with_scope(scope: &str, more: &str) -> String {
    let mut all: Vec<&str> = scope.split_whitespace().collect();
    for right in more.split_whitespace() {
        if !all.contains(&right) {
            all.push(right);
        }
    }
    all.join(" ")
}

/// A login goes only over a line that nobody reads, or stays on this machine.
fn guarded(address: String) -> Result<String, Fault> {
    let at = Url::parse(&address).ok();
    let is_here = |at: &Url| matches!(at.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if at.is_some_and(|at| at.scheme() == "https" || (at.scheme() == "http" && is_here(&at))) {
        return Ok(address);
    }
    Err(Fault::Later(format!(
        "{address} is not a protected address, so no login is sent there."
    )))
}

/// A JSON document, or `None` where there is none.
pub fn fetched(address: &str) -> Result<Option<Value>, Fault> {
    let reply = send(&Request::get(&guarded(address.to_owned())?, &[]), CALL)?;
    Ok(reply.json().filter(|about| reply.ok() && about.is_object()))
}

pub fn text(about: &Value, name: &str) -> Option<String> {
    let text = about.get(name)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn list(about: &Value, name: &str) -> Vec<String> {
    let all = about.get(name).and_then(Value::as_array);
    all.into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_goes_to_protected_addresses_only() {
        assert!(guarded("https://a.example/t".into()).is_ok());
        assert!(guarded("http://127.0.0.1:9/t".into()).is_ok());
        assert!(guarded("http://a.example/t".into()).is_err());
        assert!(guarded("file:///t".into()).is_err());
    }

    #[test]
    fn rights_are_joined_without_doubles() {
        assert_eq!(with_scope("a b", "b c"), "a b c");
    }
}
