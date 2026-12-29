//! Who asks an MCP server for something: what it says when it wants to know, and what is asked of
//! whoever keeps the person's logins.

use serde::{Deserialize, Serialize};

/// What the entry of a server, or the person, says about its sign-in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Given {
    /// A client that somebody has registered there.
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    /// The port that its registration names.
    pub callback_port: Option<u16>,
    /// The rights to ask for, and no others.
    pub scopes: Option<String>,
    /// Where the service is described that signs people in, if not where it is looked for.
    pub auth_server_metadata_url: Option<String>,
}

/// What a session says about the token that it has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Need {
    pub url: String,
    /// The token that the server has just refused.
    pub refused: Option<String>,
    /// Rights that the server wants beside those the token has.
    pub scope: Option<String>,
}

/// What a refusal says (`WWW-Authenticate`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Challenge {
    /// Where the server describes whom it trusts.
    pub metadata: Option<String>,
    /// The rights that are needed.
    pub scope: Option<String>,
    pub error: Option<String>,
}

impl Challenge {
    /// Read a header, which may hold several challenges, with commas inside of quotes.
    #[must_use]
    pub fn read(header: &str) -> Self {
        let mut rest = header;
        let all: Vec<(String, String)> = std::iter::from_fn(|| parameter(&mut rest)).collect();
        let first = |name: &str| {
            let mut fits = all.iter().filter(|(key, _)| key == name);
            fits.next().map(|(_, value)| value.clone())
        };
        Self {
            metadata: first("resource_metadata"),
            scope: first("scope"),
            error: first("error"),
        }
    }

    /// Whether the login is good and only its rights are too few.
    #[must_use]
    pub fn wants_more(&self) -> bool {
        self.error.as_deref() == Some("insufficient_scope")
    }
}

/// The next `name=value` of a header, which `rest` is then without.
fn parameter(rest: &mut &str) -> Option<(String, String)> {
    let (before, after) = rest.split_once('=')?;
    let name = before.rsplit([',', ' ']).next()?.to_ascii_lowercase();
    let (value, left) = value_of(after);
    *rest = left;
    Some((name, value))
}

/// A parameter's value at the start of `text`, quoted or bare, and what comes after it.
fn value_of(text: &str) -> (String, &str) {
    let Some(quoted) = text.strip_prefix('"') else {
        let end = text.find([',', ' ']).unwrap_or(text.len());
        let (value, left) = text.split_at(end);
        return (value.to_owned(), left);
    };
    let mut value = String::new();
    let mut signs = quoted.char_indices();
    while let Some((at, sign)) = signs.next() {
        match sign {
            '"' => return (value, quoted.get(at + 1..).unwrap_or_default()),
            '\\' => value.extend(signs.next().map(|(_, sign)| sign)),
            sign => value.push(sign),
        }
    }
    (value, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_read_with_several_challenges_and_commas_in_quotes() {
        let header = r#"Basic realm="a, scope=no", Bearer error="insufficient_scope", resource_metadata="https://a.example/x?b=c", scope="files:read files:write""#;
        let challenge = Challenge::read(header);
        assert_eq!(
            challenge.metadata.as_deref(),
            Some("https://a.example/x?b=c")
        );
        assert_eq!(challenge.scope.as_deref(), Some("files:read files:write"));
        assert!(challenge.wants_more());
        assert_eq!(Challenge::read("Bearer"), Challenge::default());
        assert_eq!(
            Challenge::read("Bearer scope=one, error=invalid_token"),
            Challenge {
                scope: Some("one".into()),
                error: Some("invalid_token".into()),
                metadata: None
            }
        );
        assert_eq!(
            value_of(r#""a \" b" rest"#),
            (r#"a " b"#.to_owned(), " rest")
        );
    }
}
