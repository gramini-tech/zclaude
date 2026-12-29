//! As whom this machine signs in to a service: a client that somebody has registered there, the
//! one from the last time, or one that is registered now (RFC 7591).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::door::Door;
use crate::accounts::oauth::browser::Flow;
use crate::accounts::oauth::http::{Body, CALL, Reply, Request, send};
use crate::accounts::oauth::refusal::Refusal;
use crate::accounts::oauth::{Fault, Port};
use crate::native::mcp::Given;
use crate::phone::push::CONTACT;

const CALLBACK: &str = "/callback";

/// As whom this machine is known there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    is_basic: bool,
    /// The port of the address that it is registered with.
    port: u16,
}

type Pairs = Vec<(String, String)>;

impl Client {
    /// A request to the token endpoint with who asks.
    pub fn asks<'a>(&self, url: &'a str, fields: &[(&str, &str)]) -> Request<'a> {
        let (more, headers) = self.names_itself();
        let mut body = Body::form(fields);
        body.0.extend(more);
        Request {
            headers,
            ..Request::post_form(url, body)
        }
    }

    /// Who asks, as fields of the form and as headers.
    fn names_itself(&self) -> (Pairs, Pairs) {
        let encoded = |text: &str| -> String {
            url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
        };
        if let Some(secret) = self.secret.as_deref().filter(|_| self.is_basic) {
            let pair = format!("{}:{}", encoded(&self.id), encoded(secret));
            let pair = base64::engine::general_purpose::STANDARD.encode(pair);
            let header = ("authorization".to_owned(), format!("Basic {pair}"));
            return (vec![], vec![header]);
        }
        let mut fields = vec![("client_id".to_owned(), self.id.clone())];
        let secret = self.secret.clone();
        fields.extend(secret.map(|secret| ("client_secret".to_owned(), secret)));
        (fields, vec![])
    }
}

/// Listen for the answer.
fn listen(door: &Door, port: Port) -> Result<Flow, Fault> {
    let mut flow = Flow::start(port, CALLBACK, &door.issuer)?;
    // By this name, since that is how such clients are registered.
    flow.redirect = format!("http://localhost:{}{CALLBACK}", flow.port);
    Ok(flow)
}

/// The listener for the answer and the client that asks: one that was given, else `last`, the one
/// from the last time, else a new one.
pub fn known(door: &Door, given: &Given, last: Option<&Client>) -> Result<(Flow, Client), Fault> {
    // What was given then is not what is registered now, and its port may be taken.
    let last = last.filter(|_| given.client_id.is_none());
    let again = last.and_then(|last| {
        let flow = listen(door, Port::Fixed(last.port)).ok()?;
        Some((flow, last.clone()))
    });
    if let Some(again) = again {
        return Ok(again);
    }
    let flow = listen(door, given.callback_port.map_or(Port::Free, Port::Fixed))?;
    let client = match &given.client_id {
        Some(id) => Client {
            id: id.clone(),
            secret: given.client_secret.clone(),
            is_basic: door.is_basic,
            port: flow.port,
        },
        None => registered(door, &flow)?,
    };
    Ok((flow, client))
}

/// Make this machine known to a service that takes anybody.
fn registered(door: &Door, flow: &Flow) -> Result<Client, Fault> {
    let at = door.register.as_ref().ok_or_else(|| {
        Fault::Needs(format!(
            "{} wants a client that is registered there. Register one with the address http://localhost:PORT{CALLBACK}, then sign in with --client-id and --callback-port.",
            door.issuer
        ))
    })?;
    let reply = send(&Request::post_json(at, &described(door, flow)), CALL)?;
    made(&reply, flow.port).ok_or_else(|| {
        let why = Refusal::of(&reply).text(reply.status);
        Fault::Later(format!("{} did not register cdeck: {why}.", door.issuer))
    })
}

fn described(door: &Door, flow: &Flow) -> Value {
    let mut about = json!({
        "client_name": "cdeck",
        "client_uri": CONTACT,
        "redirect_uris": [flow.redirect],
        "application_type": "native",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let (Some(scope), Some(about)) = (&door.scope, about.as_object_mut()) {
        about.insert("scope".to_owned(), scope.clone().into());
    }
    about
}

/// The client that a service says it has registered.
fn made(reply: &Reply, port: u16) -> Option<Client> {
    let made = reply.json().filter(|_| reply.ok())?;
    let text = |name: &str| made.get(name).and_then(Value::as_str).map(str::to_owned);
    let way = text("token_endpoint_auth_method").unwrap_or_default();
    Some(Client {
        id: text("client_id")?,
        secret: text("client_secret").filter(|_| way != "none"),
        is_basic: way != "client_secret_post",
        port,
    })
}
