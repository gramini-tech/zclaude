//! What the command line and the API share: describing this installation and updating it.

use std::path::PathBuf;

use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

pub use crate::admin::claude::claude_code;
use crate::admin::layout::{self, Kind};
use crate::admin::release::{Source, compare_versions, this_asset};
use crate::admin::update::{self, Report, UpdateError};

/// This crate's version, which is the cdeck version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn current_exe() -> Result<PathBuf, ApiError> {
    layout::current_exe()
        .map_err(|e| ApiError::internal(format!("cannot tell where cdeck runs from: {e}")))
}

/// `{version, latest, updateAvailable, install: {kind, path}, asset, platform, home}`.
/// `refresh` looks the latest version up now instead of trusting a lookup under a day old.
#[must_use]
pub fn describe(home: &Home, env: &Env, refresh: bool) -> Value {
    let exe = layout::current_exe().ok();
    let kind = exe.as_deref().map(|e| layout::kind_of(e, home));
    let latest = update::latest_version(home, env, refresh);
    json!({
        "version": VERSION,
        "latest": latest,
        "updateAvailable": latest.as_deref().is_some_and(|l| compare_versions(l, VERSION).is_gt()),
        "install": { "kind": kind.map(Kind::name), "path": exe },
        "asset": this_asset().ok(),
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "home": home.root(),
    })
}

/// Update the running binary from the latest release. A managed install is replaced at
/// `<home>/bin`; a binary elsewhere in place; a source build is refused.
pub fn perform_update(home: &Home, env: &Env, force: bool) -> Result<Report, ApiError> {
    let exe = current_exe()?;
    let kind = layout::kind_of(&exe, home);
    update::updatable(kind).map_err(ApiError::from)?;
    let target = crate::model::spelling::real(&exe).unwrap_or(exe);
    let asset = this_asset().map_err(UpdateError::from)?;
    tracing::info!(target: "update", version = VERSION, force, path = %target.display(), "self update");
    let report = update::update_binary(&Source::pick(env), &asset, &target, VERSION, force)?;
    // The new binary is in place under its own name; the shims, which are the binary under
    // other names (Windows), link to it again.
    let shims = crate::launch::shims::refresh(home, &target)?;
    tracing::info!(target: "update", outcome = ?report.outcome, to = %report.to, relinked = shims.relinked.len(), failed = ?shims.failed, "self update finished");
    Ok(Report { shims, ..report })
}
