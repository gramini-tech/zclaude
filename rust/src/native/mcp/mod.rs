//! MCP servers, as their client: over a program's pipes or over HTTP. [`a2a`] is an agent
//! elsewhere, taken as one. Speaks the version without
//! a handshake (2026-07-28), and with servers that do not know it those before (2025-11-25, and
//! the stream of 2024-11-05).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;

mod a2a;
mod card;
mod client;
mod inbox;
pub mod kit;
mod login;
pub mod own;
mod pipes;
mod place;
mod server;
mod streams;
mod talk;
#[cfg(test)]
#[cfg(unix)]
pub(crate) mod tests;
mod web;
mod who;

pub use card::{Card, Offer, Prompt};
pub use client::Client;
pub use server::{How, Http, SESSION, Server, Speaks, filled, mark};
pub use who::{Challenge, Given, Need};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
/// How long a server may think about the first question before it is taken for an old one.
const PROBE: Duration = Duration::from_secs(10);
/// How long it may take to start: some are installed on their first run.
const START: Duration = Duration::from_secs(60);
/// One call, where its entry says nothing else.
const CALL: Duration = Duration::from_secs(600);
/// Errors that only a server of the modern kind gives: an unsupported version, headers that do
/// not match the body, a missing capability.
const MODERN_ERRORS: [i64; 3] = [-32022, -32020, -32021];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    #[error("it needs a sign-in")]
    SignIn,
    /// The call did not reach it: another try does no harm.
    #[error("it does not run: {0}")]
    Gone(String),
    /// Nobody knows how far it came.
    #[error("it broke off: {0}")]
    Cut(String),
    #[error("it answered {status}: {said}")]
    Http { status: u16, said: String },
    #[error("it did not answer in {0} s")]
    Silent(u64),
    #[error("stopped")]
    Stopped,
    #[error("{message}")]
    Said { code: i64, message: String },
}

/// What a client needs of whoever starts it.
pub trait Host: Send + Sync {
    /// The project's folder.
    fn folder(&self) -> &Path;
    /// The session that it is for.
    fn session(&self) -> &str;
    /// The command that runs a program, which ends with this process.
    fn command<'a>(&'a self, program: &'a str, args: &'a [String]) -> BoxFuture<'a, Command>;
    /// The token of the person's login to a server; `None` when they have to sign in.
    fn token(&self, need: Need) -> BoxFuture<'_, Result<Option<String>, String>>;
    /// What the command `helper` says are the headers for the server `name` at `url`.
    fn headers<'a>(
        &'a self,
        name: &'a str,
        url: &'a str,
        helper: &'a str,
    ) -> BoxFuture<'a, Result<BTreeMap<String, String>, String>>;
}

/// How the id of a question begins that a server asks the person.
pub const ASKED: &str = "server.";

/// Who answers when a server has a question of its own.
pub trait Person: Send + Sync {
    /// The answer to an `elicitation/create` with these `params`.
    fn answer<'a>(&'a self, params: &'a Value) -> BoxFuture<'a, Value>;
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
