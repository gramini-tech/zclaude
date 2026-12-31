//! The company behind a login, asked for a new one in its place. Who may ask, and when, is
//! `crate::fleet::claim`'s to say.

use serde_json::Value;

use super::oauth::claude;
use super::oauth::http::{CALL, Request, send};
use super::oauth::login::{Login, Refused, refresh};
use super::servers::grant::Grant;
use crate::fleet::claim::{Answer, Away};
use crate::fleet::entries::{Kind, NEVER};
use crate::model::pool;
use crate::model::time::now_ms;

/// The same grant with the plan that its account has by now, where that is another. Blocks.
#[must_use]
pub fn with_the_plan_of_now(grant: &Value) -> Option<Value> {
    let login = claude::with_the_plan_of_now(&Login::of(grant).ok()?)?;
    serde_json::to_value(login).ok()
}

/// A login that can be renewed, by whose it is.
#[derive(Debug, Clone)]
pub enum Lineage {
    /// Of an account that cdeck signed in to.
    Account(Box<Login>),
    /// Of an MCP server.
    Server(Box<Grant>),
}

impl Lineage {
    /// `None`: nothing renews it.
    #[must_use]
    pub fn of(kind: Kind, grant: &Value) -> Option<Self> {
        match kind {
            Kind::Login => {
                let login = Login::of(grant).ok()?;
                let can_be = login.refresh_token.is_some();
                can_be.then(|| Self::Account(Box::new(login)))
            }
            Kind::McpLogin => {
                let grant = Grant::of(grant)?;
                grant
                    .can_be_renewed()
                    .then(|| Self::Server(Box::new(grant)))
            }
            _ => None,
        }
    }

    fn renewed_at(&self) -> &str {
        match self {
            Self::Account(login) => &login.token_url,
            Self::Server(grant) => grant.renewed_at(),
        }
    }

    /// Open a line to the company, which the next request to it takes.
    ///
    /// # Errors
    ///
    /// It is not reached.
    pub async fn reach(&self) -> Result<(), Away> {
        let of = self.clone();
        pool::blocking(move || of.reaches()).await
    }

    /// Ask for a new login. This uses up the old one.
    pub async fn renew(&self) -> Answer {
        let of = self.clone();
        pool::blocking(move || of.renewed()).await
    }

    fn reaches(&self) -> Result<(), Away> {
        let head = Request {
            method: "HEAD",
            ..Request::get(self.renewed_at(), &[])
        };
        send(&head, CALL).map(|_| ()).map_err(|_| Away)
    }

    /// Ask for a new login. This uses up the old one. Blocks.
    #[must_use]
    pub fn renewed(self) -> Answer {
        let from_ms = now_ms();
        let done = match self {
            Self::Account(login) => refresh(&login).map(|login| {
                let until = login.expires_at_ms.unwrap_or(NEVER);
                (serde_json::to_value(login), until)
            }),
            Self::Server(grant) => grant.renewed().map(|grant| {
                let until = grant.until_ms();
                (serde_json::to_value(grant), until)
            }),
        };
        match done {
            Ok((Ok(grant), until_ms)) => Answer::New {
                grant,
                from_ms,
                until_ms,
            },
            Err(Refused::Again(why)) => Answer::Refused(why),
            Ok((Err(_), _)) | Err(Refused::Later(_)) => Answer::Unclear,
        }
    }
}
