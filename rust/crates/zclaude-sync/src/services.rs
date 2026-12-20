//! The background jobs sync needs, asked of the service area through the daemon's
//! API: `POST setup/services/sync` installs the watch (`zclaude sync watch`),
//! `POST setup/services/keys` installs and starts the keys agent
//! (`zclaude sync keys`), and `DELETE setup/services/<name>` removes either.
//! Installing a job is the service area's work; this area only asks.

use serde_json::json;
use zclaude_core::api::Client;
use zclaude_core::paths::Home;

/// The two jobs sync owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Watch,
    Keys,
}

impl Job {
    const fn path(self) -> &'static str {
        match self {
            Self::Watch => "setup/services/sync",
            Self::Keys => "setup/services/keys",
        }
    }
}

/// Install (or start) a job. The error says why, for a warning: a job that did not come up
/// never stops sync from being on.
pub fn install(home: &Home, job: Job) -> Result<(), String> {
    Client::connect(home)
        .and_then(|client| client.post(job.path(), &json!({})))
        .map(|_| ())
        .map_err(|e| e.message)
}

/// Remove a job; a job that was never installed is not an error.
pub fn uninstall(home: &Home, job: Job) -> Result<(), String> {
    Client::connect(home)
        .and_then(|client| client.delete(job.path()))
        .map(|_| ())
        .map_err(|e| e.message)
}
