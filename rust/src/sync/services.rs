//! The background jobs sync needs, asked of the service area through the daemon's
//! API: `POST setup/services/sync` installs the watch (`cdeck sync watch`),
//! `POST setup/services/keys` installs and starts the keys agent
//! (`cdeck sync keys`), and `DELETE setup/services/<name>` removes either.
//! Installing a job is the service area's work; this area only asks.

use crate::model::api::Client;
use crate::model::paths::Home;
use serde_json::{Value, json};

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
        .map_err(|e| e.message)
        .and_then(|reply| came_up(&reply))
}

/// The daemon answers for a job that the system refused too, and says why.
fn came_up(reply: &Value) -> Result<(), String> {
    let refused = reply
        .pointer("/services/0")
        .filter(|job| job.get("installed") == Some(&json!(false)));
    match refused {
        None => Ok(()),
        Some(job) => Err(job
            .get("detail")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|why| !why.is_empty())
            .unwrap_or("the system refused it")
            .to_owned()),
    }
}

/// Remove a job; a job that was never installed is not an error.
pub fn uninstall(home: &Home, job: Job) -> Result<(), String> {
    Client::connect(home)
        .and_then(|client| client.delete(job.path()))
        .map(|_| ())
        .map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_the_system_refused_is_not_said_to_run() {
        let reply = |job: Value| json!({ "services": [job] });
        let up = json!({ "name": "sync", "installed": true, "detail": null });
        assert_eq!(came_up(&reply(up)), Ok(()));
        let refused = json!({ "installed": false, "detail": "ERROR: Access is denied.\n" });
        assert_eq!(
            came_up(&reply(refused)),
            Err("ERROR: Access is denied.".to_owned())
        );
        let silent = json!({ "installed": false, "detail": null });
        assert_eq!(
            came_up(&reply(silent)),
            Err("the system refused it".to_owned())
        );
    }
}
