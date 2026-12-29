//! Where a server at an address is spoken to, and as what: the version agreed on, the session that
//! it gave, and the other address that one of the oldest kind names.

use std::sync::Mutex;

use reqwest::RequestBuilder;
use url::Url;

use super::server::Http;
use super::{McpError, locked};

pub struct Place {
    pub url: String,
    is_sse: bool,
    version: Mutex<String>,
    session: Mutex<Option<String>>,
    /// Where messages go when it is not the server's own address.
    door: Mutex<Option<Url>>,
}

impl Place {
    pub fn new(about: &Http, version: &str) -> Self {
        Self {
            url: about.url.clone(),
            is_sse: about.is_sse,
            version: Mutex::new(version.to_owned()),
            session: Mutex::default(),
            door: Mutex::default(),
        }
    }

    /// Speak this version from now on.
    pub fn speaks(&self, version: &str) {
        version.clone_into(&mut locked(&self.version));
    }

    /// Whether its answers come over one stream.
    pub fn is_sse(&self) -> bool {
        self.is_sse || locked(&self.door).is_some()
    }

    /// Where messages go.
    pub fn address(&self) -> String {
        let door = locked(&self.door).as_ref().map(ToString::to_string);
        door.unwrap_or_else(|| self.url.clone())
    }

    /// Messages go to `door` from now on, which has to be the server's own.
    pub fn moves(&self, door: &str) -> Result<(), McpError> {
        let gone = |e: url::ParseError| McpError::Gone(e.to_string());
        let own = Url::parse(&self.url).map_err(gone)?;
        let door = own.join(door.trim()).map_err(gone)?;
        if door.origin() != own.origin() {
            let why = format!("it sends its calls elsewhere, to {door}");
            return Err(McpError::Gone(why));
        }
        *locked(&self.door) = Some(door);
        Ok(())
    }

    /// `request` with what the server is to know of the state it is asked in.
    pub fn on(&self, request: RequestBuilder) -> RequestBuilder {
        let request = request.header("mcp-protocol-version", &*locked(&self.version));
        match &*locked(&self.session) {
            Some(session) => request.header("mcp-session-id", session),
            None => request,
        }
    }

    /// Go on in the session that an answer names. One that the server has forgotten is over:
    /// whoever wants it starts a new one.
    pub fn keeps(&self, status: u16, given: Option<String>) -> Result<(), McpError> {
        let mut session = locked(&self.session);
        if status == 404 && session.is_some() {
            return Err(McpError::Gone("its session ended".to_owned()));
        }
        if given.is_some() {
            *session = given;
        }
        Ok(())
    }
}
