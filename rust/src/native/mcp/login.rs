//! Who asks a server at an address, as headers of the moment.

use std::sync::Arc;

use super::server::Http;
use super::web::Headers;
use super::{Challenge, Host, McpError, Need};

const AUTHORIZATION: &str = "authorization";
const BEARER: &str = "Bearer ";

pub struct Login {
    name: String,
    about: Http,
    host: Arc<dyn Host>,
    held: tokio::sync::Mutex<Option<Headers>>,
}

/// Headers that a server did not take, and what it said.
pub type Refused<'a> = (&'a Headers, &'a Challenge);

impl Login {
    pub fn new(name: &str, about: &Http, host: Arc<dyn Host>) -> Self {
        Self {
            name: name.to_owned(),
            about: about.clone(),
            host,
            held: tokio::sync::Mutex::default(),
        }
    }

    /// The headers that say who asks: those of the file, of its helper, and the token of the
    /// person's login where neither names anybody. `refused` are those that did not do.
    pub async fn headers(&self, refused: Option<Refused<'_>>) -> Result<Headers, McpError> {
        let mut held = self.held.lock().await;
        if let Some(now) = &*held
            && refused.is_none_or(|(old, _)| old != now)
        {
            return Ok(now.clone());
        }
        let mut now = lower(&self.about.headers);
        if let Some(helper) = &self.about.helper {
            let said = self.host.headers(&self.name, &self.about.url, helper).await;
            now.extend(lower(&said.map_err(McpError::Gone)?));
        }
        if !now.contains_key(AUTHORIZATION) {
            let token = self.host.token(self.need(refused)).await;
            let token = token.map_err(McpError::Gone)?;
            now.extend(token.map(|token| (AUTHORIZATION.to_owned(), format!("{BEARER}{token}"))));
        }
        *held = Some(now.clone());
        Ok(now)
    }

    /// What is asked of whoever keeps the person's logins.
    fn need(&self, refused: Option<Refused<'_>>) -> Need {
        let token = refused.and_then(|(old, _)| old.get(AUTHORIZATION)?.strip_prefix(BEARER));
        let more = refused.filter(|(_, challenge)| challenge.wants_more());
        Need {
            url: self.about.url.clone(),
            refused: token.map(str::to_owned),
            scope: more.and_then(|(_, challenge)| challenge.scope.clone()),
        }
    }
}

fn lower(headers: &Headers) -> Headers {
    let of = |(name, value): (&String, &String)| (name.to_ascii_lowercase(), value.clone());
    headers.iter().map(of).collect()
}
