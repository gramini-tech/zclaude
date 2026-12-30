//! Whether a newer cdeck exists, and whether an older installation is still about.

use serde_json::Value;

use super::check;
use crate::admin::release::compare_versions;
use crate::admin::update;
use crate::model::env::Env;
use crate::model::paths::Home;

pub fn newer_release(home: &Home, env: &Env, current: &str) -> Value {
    let latest = update::latest_version(home, env, false);
    match latest {
        Some(l) if compare_versions(&l, current).is_gt() => check(
            "release",
            "warn",
            format!("{l} is available (this is {current})"),
            Some("`cdeck self update`"),
        ),
        Some(l) => check(
            "release",
            "ok",
            format!("{current} is the newest ({l})"),
            None,
        ),
        None => check(
            "release",
            "ok",
            "the latest release is not known (offline, or none published yet)",
            None,
        ),
    }
}

pub fn old_node_install(home: &Home) -> Option<Value> {
    crate::former::node::program(home).map(|app| {
        check(
            "node-install",
            "warn",
            format!("the old Node version is still at {}", app.display()),
            Some("An open session runs on it. It goes when the daemon next starts without one: `cdeck setup services --restart`."),
        )
    })
}
