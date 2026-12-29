//! Where one signs in to an MCP server: what the server says when it refuses, whom it trusts
//! (RFC 9728), and what that service can do (RFC 8414, `OpenID` discovery). By the specification
//! of 2026-07-28, and for older servers by that of 2025-03-26, where the server signs people in itself.

use serde_json::{Value, json};
use url::Url;

use super::door::{Door, fetched, list, text};
use crate::accounts::oauth::Fault;
use crate::accounts::oauth::http::{CALL, Reply, Request, send};
use crate::native::mcp::Challenge;

const VERSION: &str = "2026-07-28";

/// Find the way in to `server`; `told` is where its service is described, if somebody says so.
pub fn find(server: &str, told: Option<&str>) -> Result<Door, Fault> {
    let at =
        Url::parse(server).map_err(|e| Fault::Needs(format!("{server} is no address ({e}).")))?;
    let refused = knock(server)?;
    let header = refused.header("www-authenticate");
    let asked = Refusal {
        at,
        status: refused.status,
        challenge: header.map(Challenge::read).unwrap_or_default(),
    };
    told.map_or_else(|| asked.trusted(), |told| asked.told(told))
}

/// A server that has refused somebody unknown.
struct Refusal {
    at: Url,
    status: u16,
    challenge: Challenge,
}

impl Refusal {
    /// The service that is described at `place`.
    fn told(&self, place: &str) -> Result<Door, Fault> {
        let known = fetched(place)?
            .ok_or_else(|| Fault::Later(format!("{place} describes no service.")))?;
        let issuer = text(&known, "issuer").unwrap_or_else(|| place.to_owned());
        Door::of(
            &known,
            &issuer,
            bare(&self.at),
            self.challenge.scope.clone(),
        )
    }

    /// The service that the server names, or the server itself.
    fn trusted(&self) -> Result<Door, Fault> {
        let about = described(&self.at, &self.challenge)?;
        if about.is_none() && self.status != 401 {
            return Err(Fault::Needs(format!(
                "{} asks for no sign-in: it answered {}.",
                self.at, self.status
            )));
        }
        let about = about.unwrap_or_default();
        match list(&about, "authorization_servers").first() {
            Some(issuer) => self.by(issuer, &about),
            None => self.by_itself(),
        }
    }

    /// The service `issuer`, which the server's description `about` names.
    fn by(&self, issuer: &str, about: &Value) -> Result<Door, Fault> {
        let resource = text(about, "resource").unwrap_or_else(|| bare(&self.at));
        if !covers(&resource, &self.at) {
            return Err(Fault::Later(format!(
                "{} says that it is {resource}, which is another server. Nothing was sent there.",
                self.at
            )));
        }
        let known = service(issuer)?.ok_or_else(|| {
            Fault::Later(format!(
                "{issuer}, which signs people in for {}, does not say how.",
                self.at
            ))
        })?;
        if !list(&known, "code_challenge_methods_supported").contains(&"S256".to_owned()) {
            return Err(Fault::Later(format!(
                "{issuer} does not protect a sign-in as MCP asks for (PKCE with S256), so none is made."
            )));
        }
        let all = list(about, "scopes_supported").join(" ");
        let wanted = self.challenge.scope.clone();
        let wanted = wanted.or_else(|| (!all.is_empty()).then_some(all));
        Door::of(&known, issuer, resource, wanted)
    }

    /// An older server signs people in itself, at places that it may describe.
    fn by_itself(&self) -> Result<Door, Fault> {
        let origin = self.at.origin().ascii_serialization();
        let known = service(&origin)?.unwrap_or_else(|| {
            json!({
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
            })
        });
        Door::of(
            &known,
            &origin,
            bare(&self.at),
            self.challenge.scope.clone(),
        )
    }
}

/// Ask for something, so that the server refuses and says why.
fn knock(server: &str) -> Result<Reply, Fault> {
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": VERSION,
        "io.modelcontextprotocol/clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let body =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta } });
    let request = Request::post_json(server, &body)
        .with("accept", "application/json, text/event-stream")
        .with("mcp-protocol-version", VERSION)
        .with("mcp-method", "tools/list");
    send(&request, CALL)
}

/// The server's description of itself: where the refusal says, else at the known places.
fn described(at: &Url, challenge: &Challenge) -> Result<Option<Value>, Fault> {
    if let Some(told) = &challenge.metadata {
        return fetched(told);
    }
    let origin = at.origin().ascii_serialization();
    let known = format!("{origin}/.well-known/oauth-protected-resource");
    let path = at.path().trim_end_matches('/');
    if !path.is_empty()
        && let Some(about) = fetched(&format!("{known}{path}"))?
    {
        return Ok(Some(about));
    }
    fetched(&known)
}

/// What the service `issuer` says about itself, if it says that it is `issuer`.
fn service(issuer: &str) -> Result<Option<Value>, Fault> {
    let at =
        Url::parse(issuer).map_err(|e| Fault::Later(format!("{issuer} is no address ({e}).")))?;
    let origin = at.origin().ascii_serialization();
    let path = at.path().trim_end_matches('/');
    let mut places = vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        places.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    for place in places {
        let Some(known) = fetched(&place)? else {
            continue;
        };
        if known.get("issuer").and_then(Value::as_str) == Some(issuer) {
            return Ok(Some(known));
        }
        tracing::info!(issuer, place, "names another service, and is not used");
    }
    Ok(None)
}

/// The server's address as a resource: no question, no fragment, no slash that a library added.
fn bare(at: &Url) -> String {
    let origin = at.origin().ascii_serialization();
    format!("{origin}{}", at.path().trim_end_matches('/'))
}

/// Whether what calls itself `resource` is the server at `at`, or the whole of which it is a part.
fn covers(resource: &str, at: &Url) -> bool {
    let Ok(resource) = Url::parse(resource) else {
        return false;
    };
    let (whole, part) = (
        resource.path().trim_end_matches('/'),
        at.path().trim_end_matches('/'),
    );
    resource.origin() == at.origin()
        && part
            .strip_prefix(whole)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_covered_by_itself_and_by_what_it_is_a_part_of() {
        let at = Url::parse("https://a.example/mcp/one").unwrap();
        for yes in [
            "https://a.example/mcp/one",
            "https://a.example/mcp/",
            "https://a.example",
        ] {
            assert!(covers(yes, &at), "{yes}");
        }
        for no in [
            "https://b.example/mcp/one",
            "https://a.example/mcp/o",
            "http://a.example/mcp/one",
            "x",
        ] {
            assert!(!covers(no, &at), "{no}");
        }
        assert_eq!(
            bare(&Url::parse("https://a.example").unwrap()),
            "https://a.example"
        );
    }
}
