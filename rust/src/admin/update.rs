//! `self update`: look up the latest release, download this platform's binary,
//! verify it against the release's sums, check that it runs, and replace the
//! installed binary atomically.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{Read, read_json, write_json_atomic};
use serde_json::json;

use crate::admin::layout::Kind;
use crate::admin::release::{ReleaseError, Source, compare_versions, fetch_verified};

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Release(#[from] ReleaseError),
    #[error("this zclaude was built from a source checkout")]
    Checkout,
    #[error("the downloaded binary does not run: {0}")]
    NotRunnable(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<UpdateError> for ApiError {
    fn from(error: UpdateError) -> Self {
        let message = error.to_string();
        match error {
            UpdateError::Release(ReleaseError::NoRelease) => Self::not_found(message)
                .with_hint("Releases are published to github.com/gramini-tech/zclaude."),
            UpdateError::Release(ReleaseError::UnsupportedPlatform { .. })
            | UpdateError::Checkout => Self::invalid(message)
                .with_hint("Update a source build with `git pull` and `cargo build --release`."),
            UpdateError::Release(ReleaseError::Io(_)) | UpdateError::Io(_) => {
                Self::internal(message)
            }
            UpdateError::Release(_) | UpdateError::NotRunnable(_) => {
                Self::new(crate::model::api::ErrorKind::Upstream, message)
                    .with_hint("The installed binary was not changed.")
            }
        }
    }
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    Updated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    pub from: String,
    pub to: String,
    pub path: PathBuf,
}

/// Replace `target` with the finished file `new`, in one rename. On Windows a
/// running binary cannot be overwritten but can be renamed, so the old one is
/// moved aside first (and put back if the second rename fails).
pub fn replace_binary(new: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let aside = target.with_extension("old");
        let _ = std::fs::remove_file(&aside);
        let moved = std::fs::rename(target, &aside).is_ok();
        return std::fs::rename(new, target).inspect_err(|_| {
            if moved {
                let _ = std::fs::rename(&aside, target);
            }
        });
    }
    #[cfg(not(windows))]
    std::fs::rename(new, target)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// `<binary> --version`, which must answer `zclaude <version>` within ten seconds.
fn smoke_test(binary: &Path) -> Result<String, String> {
    let ran = crate::admin::proc::run(
        Command::new(binary).arg("--version"),
        Duration::from_secs(10),
    )
    .map_err(|e| e.to_string())?;
    if ran.timed_out {
        return Err("it did not answer `--version` in ten seconds".into());
    }
    match ran
        .stdout
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("zclaude "))
    {
        Some(version) if ran.ok => Ok(version.trim().to_owned()),
        _ => Err(format!("`--version` answered {:?}", ran.text())),
    }
}

/// Bring `target` up to the latest release, or leave it when it is current.
/// Nothing is written to `target` until the download has been verified and has run once.
pub fn update_binary(
    source: &Source,
    asset: &str,
    target: &Path,
    current: &str,
    force: bool,
) -> Result<Report, UpdateError> {
    let release = source.latest()?;
    let latest = release.version().to_owned();
    let report = |outcome| Report {
        outcome,
        from: current.to_owned(),
        to: latest.clone(),
        path: target.to_path_buf(),
    };
    if !force && compare_versions(&latest, current).is_le() {
        return Ok(report(Outcome::UpToDate));
    }
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let staged = dir.join(format!(".zclaude-update-{}.tmp", std::process::id()));
    let done = (|| {
        fetch_verified(source, &release, asset, &staged)?;
        make_executable(&staged)?;
        smoke_test(&staged).map_err(UpdateError::NotRunnable)?;
        replace_binary(&staged, target)?;
        Ok(report(Outcome::Updated))
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    done
}

/// What the last lookup of the latest version found.
fn cache_path(home: &Home) -> PathBuf {
    home.root().join("update-check.json")
}

const CHECK_EVERY_MS: u64 = 24 * 60 * 60 * 1000;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// The latest version the last check found and when it ran (ms since the epoch).
#[must_use]
pub fn cached_latest(home: &Home) -> Option<(String, u64)> {
    let Read::Json(value) = read_json(&cache_path(home)) else {
        return None;
    };
    Some((
        value.get("latest")?.as_str()?.to_owned(),
        value.get("checkedAt")?.as_u64()?,
    ))
}

/// The latest version: the remembered one when it is under a day old and `refresh` is
/// not set, else a new lookup (remembered on success). `None` when it cannot be found.
#[must_use]
pub fn latest_version(home: &Home, env: &Env, refresh: bool) -> Option<String> {
    let cached = cached_latest(home);
    let fresh = cached
        .as_ref()
        .is_some_and(|(_, at)| now_ms().saturating_sub(*at) < CHECK_EVERY_MS);
    if fresh && !refresh {
        return cached.map(|(v, _)| v);
    }
    if env.flag("ZCLAUDE_NO_UPDATE_CHECK") && !refresh {
        return cached.map(|(v, _)| v);
    }
    match Source::pick(env).latest() {
        Ok(release) => {
            let version = release.version().to_owned();
            let _ = write_json_atomic(
                &cache_path(home),
                &json!({ "latest": version, "checkedAt": now_ms() }),
                0o600,
            );
            Some(version)
        }
        Err(error) => {
            tracing::debug!(target: "update", %error, "latest version not found");
            cached.map(|(v, _)| v)
        }
    }
}

/// Whether `kind` may be updated in place.
pub fn updatable(kind: Kind) -> Result<(), UpdateError> {
    if kind == Kind::Checkout {
        Err(UpdateError::Checkout)
    } else {
        Ok(())
    }
}
