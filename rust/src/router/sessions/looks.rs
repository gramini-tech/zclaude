//! The calls that only look something up on the disk.

use std::sync::Arc;

use serde_json::{Value, json};

use super::Sessions;
use super::asked::Asked;
use super::http::{number, text};
use crate::harness::{self, Place};
use crate::model::api::{ApiError, Reply};
use crate::model::env::Env;

/// What can be said from the disk alone.
pub(super) fn looked_up(sessions: &Arc<Sessions>, asked: Asked, query: Option<&str>) -> Reply {
    match asked {
        Asked::Harnesses => Ok(known()),
        Asked::Projects => sessions.projects(),
        Asked::Folder => sessions.lies_at(&text(query, "at").unwrap_or_default()),
        Asked::Show(id) => sessions.show(&id),
        Asked::Commands(id) => sessions.commands(&id),
        Asked::Files(id) => sessions.files(&id, &text(query, "like").unwrap_or_default()),
        Asked::Tree(id) => sessions.tree(&id, &text(query, "at").unwrap_or_default()),
        Asked::Changed(id) => sessions.changed(&id),
        Asked::List(id) => {
            let (item, at) = (text(query, "item"), text(query, "at"));
            sessions.list(&id, item.as_deref(), at.as_deref())
        }
        Asked::Messages(id) => {
            sessions.messages(&id, number(query, "after"), number(query, "upto"))
        }
        Asked::Places(id) => Ok(json!(sessions.places(&id)?)),
        _ => Err(ApiError::invalid("that call takes a body")),
    }
}

/// The harnesses, each with whether it can work here.
fn known() -> Value {
    let env = Env::process();
    let all: Vec<_> = harness::all()
        .iter()
        .map(|h| {
            let told = |ready| json!({ "ready": ready });
            let ready = (h.ready(Place::Headless, &env))
                .map_or_else(|fault| json!({ "fault": fault }), told);
            json!({
                "id": h.id(),
                "state": ready,
                "can": h.can(Place::Headless),
                "options": h.options(Place::Headless),
            })
        })
        .collect();
    json!({ "harnesses": all })
}
