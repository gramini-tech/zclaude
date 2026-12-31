//! What a token endpoint says when it refuses, as JSON or as a form.

use serde_json::Value;

use super::http::Reply;
use super::login::pairs;

/// The tokens that died with the refresh, as the companies spell them.
const DEAD: [&str; 8] = [
    "invalid_grant",
    "invalid_client",
    "unauthorized_client",
    "expired_token",
    "refresh_token_expired",
    "refresh_token_reused",
    "refresh_token_invalidated",
    "refresh token expired",
];

pub struct Refusal {
    pub error: String,
    pub description: Option<String>,
    /// How many seconds to wait between two questions.
    pub interval: Option<u64>,
}

/// The kind of an error that is told as an object of its own (Anthropic).
fn kind_of(reply: &Reply) -> Option<String> {
    let said = reply.json()?;
    let kind = said.pointer("/error/type").and_then(Value::as_str)?;
    Some(kind.to_owned())
}

impl Refusal {
    #[must_use]
    pub fn of(reply: &Reply) -> Self {
        let pairs = pairs(reply);
        let get = |name: &str| {
            let found = pairs.iter().find(|(key, _)| key == name);
            let value = found.map(|(_, value)| value.trim().to_owned());
            value.filter(|value| !value.is_empty())
        };
        Self {
            error: get("error").or_else(|| kind_of(reply)).unwrap_or_default(),
            description: get("error_description"),
            interval: get("interval").and_then(|value| value.parse().ok()),
        }
    }

    /// What to tell the person of an answer with this status.
    #[must_use]
    pub fn text(&self, status: u16) -> String {
        match (self.error.as_str(), self.description.as_deref()) {
            ("", None) => format!("HTTP {status}"),
            ("", Some(description)) => description.to_owned(),
            (error, None) => error.to_owned(),
            (error, Some(description)) => format!("{error}: {description}"),
        }
    }

    /// Whether this answer to a refresh ends the login for good.
    #[must_use]
    pub fn is_final(&self, status: u16) -> bool {
        let code = self.error.to_ascii_lowercase();
        DEAD.contains(&code.as_str()) || (status == 401 && code.is_empty())
    }
}
