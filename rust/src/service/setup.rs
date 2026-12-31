//! What cdeck has put on the machine, as data.

use serde_json::{Value, json};

use crate::service::defs::EVERY;
use crate::service::manager::{Manager, Status};

fn service_value(status: &Status) -> Value {
    json!({
        "name": status.name,
        "label": status.label,
        "mechanism": status.mechanism,
        "installed": status.installed,
        "loaded": status.loaded,
        "running": status.running,
        "current": status.current,
        "path": status.path.as_ref().map(|p| p.display().to_string()),
    })
}

/// `GET setup`: every service of this machine.
#[must_use]
pub fn status_value(manager: &Manager<'_>) -> Value {
    let services: Vec<Value> = EVERY
        .iter()
        .map(|d| service_value(&manager.status(d)))
        .collect();
    json!({ "services": services })
}
