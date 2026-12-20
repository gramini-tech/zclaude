//! `auto`: the account the router ranks first for a class of work. The ranking
//! belongs to the accounts area and is served by the daemon (`GET best`); the
//! launcher only asks. It never refuses: with nothing readable the caller falls
//! back to the default login.

use crate::model::api::Client;
use crate::model::paths::Home;
use serde_json::Value;

/// The profile `auto` stands for now, or why none could be chosen.
pub fn pick(home: &Home) -> Result<(String, String), String> {
    let client = Client::connect(home).map_err(|e| e.message)?;
    let reply = client.get("best").map_err(|e| e.message)?;
    let text = |field: &str| reply.get(field).and_then(Value::as_str).map(str::to_owned);
    match text("target") {
        Some(target) => Ok((target, text("reason").unwrap_or_default())),
        None => Err(text("reason").unwrap_or_else(|| "no account has room".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_daemon_auto_gives_a_reason_instead_of_failing_the_launch() {
        let dir = tempfile::tempdir().unwrap();
        assert!(pick(&Home::at(dir.path())).is_err());
    }
}
