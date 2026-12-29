//! The role that the settings give to a session.

use serde_json::{Value, json};

use super::{Fact, Here};
use crate::native::boot::roles;

/// The role that the settings give to a session that a person starts.
pub struct OwnRole;

impl Fact for OwnRole {
    fn key(&self) -> &'static str {
        "role"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        if here.cx.journal.opened().parent.is_some() {
            return None;
        }
        let role = roles::named(&here.boot.settings, &here.now.roles)?;
        Some(json!(role.name))
    }

    fn first(&self, _: &Value, here: &Here<'_>) -> String {
        let role = roles::named(&here.boot.settings, &here.now.roles);
        let read = role.and_then(|role| {
            let read = role.read(&here.boot.places, here.boot.settings.trusted);
            read.ok()
        });
        read.map_or_else(String::new, |(_, text)| {
            format!("Your role in this session, as the user has set it:\n{text}")
        })
    }

    fn changed(&self, _: &Value, now: &Value, here: &Here<'_>) -> String {
        self.first(now, here)
    }
}
