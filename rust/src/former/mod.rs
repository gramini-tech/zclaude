//! cdeck was called zclaude until 0.7.0. Everything that still knows the old name is here:
//! what a session opened by the old version goes on sending ([`variable`], [`request`]) and
//! the one move of a machine's folder, services and secrets ([`adopt`]). The release after
//! the renaming one deletes this module.
//!
//! Three kinds of old name are not here, because they are stored data and stay: the labels of
//! the sync vault's cryptography (`sync::crypto`), the salts of two hashes in the router, and
//! the repository's address.

pub mod adopt;
pub mod ledger;
pub mod node;

use http::{HeaderName, Request, Uri};

const VARIABLES: (&str, &str) = ("ZCLAUDE_", "CDECK_");
const HEADERS: (&str, &str) = ("x-zclaude-", "x-cdeck-");
const PATHS: (&str, &str) = ("/__zclaude/", "/__cdeck/");

/// Today's spelling of an environment variable of the old version; `None` for any other.
#[must_use]
pub fn variable(name: &str) -> Option<String> {
    name.strip_prefix(VARIABLES.0)
        .map(|rest| format!("{}{rest}", VARIABLES.1))
}

/// A request of an old session, console page or editor, spelled as this version reads it. A
/// header that is also there under its new name keeps the new one's value.
pub fn request<B>(request: &mut Request<B>) {
    let old: Vec<HeaderName> = request
        .headers()
        .keys()
        .filter(|name| name.as_str().starts_with(HEADERS.0))
        .cloned()
        .collect();
    for name in old {
        let Some(value) = request.headers_mut().remove(&name) else {
            continue;
        };
        let renamed = name.as_str().replacen(HEADERS.0, HEADERS.1, 1);
        if let Ok(renamed) = HeaderName::try_from(renamed) {
            request.headers_mut().entry(renamed).or_insert(value);
        }
    }
    let asked = request
        .uri()
        .path_and_query()
        .map_or("", http::uri::PathAndQuery::as_str);
    if let Some(rest) = asked.strip_prefix(PATHS.0)
        && let Ok(uri) = Uri::try_from(format!("{}{rest}", PATHS.1))
    {
        *request.uri_mut() = uri;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;

    #[test]
    fn only_the_old_versions_variables_have_a_new_spelling() {
        assert_eq!(variable("ZCLAUDE_HOME").as_deref(), Some("CDECK_HOME"));
        assert_eq!(variable("CDECK_HOME"), None);
        assert_eq!(variable("MY_ZCLAUDE_HOME"), None);
    }

    #[test]
    fn an_old_sessions_request_reads_as_a_new_ones() {
        let mut asked = Request::builder()
            .uri("/__zclaude/api/profiles?all=1")
            .header("x-zclaude-token", "old")
            .header("x-zclaude-profile", "work")
            .header("x-cdeck-profile", "side")
            .header("x-other", "kept")
            .body(())
            .unwrap();
        request(&mut asked);
        assert_eq!(asked.uri(), "/__cdeck/api/profiles?all=1");
        let header = |name: &str| asked.headers().get(name).map(|v| v.to_str().unwrap());
        assert_eq!(header("x-cdeck-token"), Some("old"));
        assert_eq!(header("x-cdeck-profile"), Some("side"), "the new name wins");
        assert_eq!(header("x-other"), Some("kept"));
        assert!(!asked.headers().contains_key("x-zclaude-token"));
    }

    #[test]
    fn a_model_request_keeps_its_address() {
        let mut asked = Request::builder()
            .uri("/v1/messages?beta=true")
            .body(())
            .unwrap();
        request(&mut asked);
        assert_eq!(asked.uri(), "/v1/messages?beta=true");
    }

    #[test]
    fn an_old_sessions_variables_are_read_under_the_new_name() {
        let env = Env::respelled(
            [
                ("ZCLAUDE_HOME", "/old"),
                ("ZCLAUDE_MODEL", "a"),
                ("CDECK_MODEL", "b"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        );
        assert_eq!(env.get("CDECK_HOME"), Some("/old"));
        assert_eq!(env.get("CDECK_MODEL"), Some("b"));
    }
}
