//! What is left of a Claude account, asked with its token: the fleet's, or that of `~/.claude`.

use std::path::Path;

use crate::model::credentials::{self, Login, SystemSecurity};
use crate::providers::{Credential, ProviderId, driver};

use super::lookup::{Entry, Sources, empty, polled};

pub(super) fn default_entry(home_dir: &Path, sources: &Sources<'_>, now: f64) -> Entry {
    let login = Login::Default {
        home_dir: home_dir.to_owned(),
    };
    let text = match credentials::read_login(&SystemSecurity, &login, sources.env) {
        Ok(Some(text)) => text,
        Ok(None) => return empty("unauthorized", Some("no login in the store")),
        Err(error) => return empty("unknown", Some(&error.to_string())),
    };
    let Some(oauth) = credentials::parse_login(&text) else {
        return empty("unauthorized", Some("the stored login does not parse"));
    };
    if oauth.expires_at_ms.is_none_or(|at| at <= now) {
        return empty("stale-token", None);
    }
    asked_of_anthropic(oauth.access_token, sources, now)
}

pub(super) fn asked_of_anthropic(token: String, sources: &Sources<'_>, now: f64) -> Entry {
    polled(
        driver(ProviderId::Anthropic).poll(
            Some(&sources.endpoints.anthropic_usage),
            &Credential::Secret(token),
        ),
        now,
    )
}
