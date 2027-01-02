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
use crate::model::version;
use serde_json::json;

use crate::admin::layout::Kind;
use crate::admin::release::{ReleaseError, Source, fetch_verified};

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Release(#[from] ReleaseError),
    #[error("this cdeck was built from a source checkout")]
    Checkout,
    #[error("the downloaded binary does not run: {0}")]
    NotRunnable(String),
    #[error("{path} was not replaced: {source}")]
    NotWritable {
        path: PathBuf,
        source: std::io::Error,
    },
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
            UpdateError::NotWritable { .. } => {
                Self::new(crate::model::api::ErrorKind::Conflict, message).with_hint(
                    "Its folder must be writable by this account. `cdeck self install` keeps cdeck in ~/.cdeck/bin; a copy elsewhere is replaced as the account that owns it.",
                )
            }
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
    /// On Windows, where a shim is this binary under another name: what relinking them did.
    pub shims: crate::launch::shims::Refreshed,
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
        std::fs::rename(new, target).inspect_err(|_| {
            if moved {
                let _ = std::fs::rename(&aside, target);
            }
        })
    }
    #[cfg(not(windows))]
    std::fs::rename(new, target)
}

/// Mode 0755, for a binary about to be run and installed (`self update`'s download, `self install`'s copy).
#[cfg(unix)]
pub(crate) fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps)] // as the one for Unix
pub(crate) fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// `<binary> --version`, which must answer `cdeck <version>` within ten seconds.
fn smoke_test(binary: &Path) -> Result<String, String> {
    let ran = crate::model::proc::run(
        Command::new(binary).arg("--version"),
        None,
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
        .and_then(|l| l.strip_prefix("cdeck "))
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
        shims: crate::launch::shims::Refreshed::default(),
    };
    if !force && version::compare(&latest, current).is_le() {
        return Ok(report(Outcome::UpToDate));
    }
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    // Every file error from here on is about the folder the binary lives in (staging beside
    // it, the rename onto it): named as such, with the way on.
    let in_target_folder = |error: UpdateError| match error {
        UpdateError::Release(ReleaseError::Io(source)) | UpdateError::Io(source) => {
            UpdateError::NotWritable {
                path: target.to_path_buf(),
                source,
            }
        }
        other => other,
    };
    let staged = dir.join(format!(".cdeck-update-{}.tmp", std::process::id()));
    let done: Result<Report, UpdateError> = std::fs::create_dir_all(dir)
        .map_err(UpdateError::from)
        .and_then(|()| {
            remove_stale_staging(dir);
            (|| {
                fetch_verified(source, &release, asset, &staged)?;
                make_executable(&staged)?;
                smoke_test(&staged).map_err(UpdateError::NotRunnable)?;
                replace_binary(&staged, target)?;
                Ok(report(Outcome::Updated))
            })()
        })
        .map_err(in_target_folder);
    if done.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    done
}

/// Take out what an update that was killed left in `dir`: its staged download
/// (`.cdeck-update-<pid>.tmp`, the sums beside it) or a `gh` download's directory
/// (`.gh-<pid>-<asset>/`), for a pid that no longer runs. A live pid's files are another
/// update in flight and stay.
fn remove_stale_staging(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = [".cdeck-update-", ".gh-"]
            .into_iter()
            .find_map(|prefix| name.strip_prefix(prefix))
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse::<u32>().ok());
        let stale = pid.is_some_and(|pid| {
            pid != std::process::id() && !crate::model::router_state::pid_alive(pid)
        });
        if stale {
            let path = entry.path();
            let gone = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(error) = gone {
                tracing::debug!(target: "update", path = %path.display(), %error, "a leftover of an earlier update stayed");
            }
        }
    }
}

/// What the last lookup of the latest version found.
fn cache_path(home: &Home) -> PathBuf {
    home.root().join("update-check.json")
}

const CHECK_EVERY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a lookup that found nothing (offline, no release yet) is remembered.
const RETRY_FAILED_MS: u64 = 60 * 60 * 1000;

/// The last check, as `update-check.json` keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The latest version known (from this check, else an earlier one).
    pub latest: Option<String>,
    pub at_ms: u64,
    /// Whether this check reached a release.
    pub found: bool,
}

#[must_use]
pub fn cached_latest(home: &Home) -> Option<Checked> {
    let Read::Json(value) = read_json(&cache_path(home)) else {
        return None;
    };
    let latest = value
        .get("latest")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Some(Checked {
        at_ms: value.get("checkedAt")?.as_u64()?,
        // Files from before `found` was kept held only successful checks.
        found: value
            .get("found")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(latest.is_some()),
        latest,
    })
}

/// The latest version: the remembered one while its check is recent (a day after a found
/// release, an hour after a failed lookup) and `refresh` is not set, else a new lookup. Both
/// outcomes are remembered, so an offline machine or a repository with no release costs one
/// network round trip an hour, not one per call. `None` when none is known.
#[must_use]
pub fn latest_version(home: &Home, env: &Env, refresh: bool) -> Option<String> {
    let cached = cached_latest(home);
    let now = crate::model::time::now_ms().unsigned_abs();
    let fresh = cached.as_ref().is_some_and(|last| {
        let every = if last.found {
            CHECK_EVERY_MS
        } else {
            RETRY_FAILED_MS
        };
        // A check dated ahead of now (the clock went back) is stale, not fresh.
        last.at_ms <= now && now - last.at_ms < every
    });
    let known = cached.and_then(|last| last.latest);
    if (fresh || env.flag("CDECK_NO_UPDATE_CHECK")) && !refresh {
        return known;
    }
    let found = match Source::pick(env).latest() {
        Ok(release) => Some(release.version().to_owned()),
        Err(error) => {
            tracing::debug!(target: "update", %error, "latest version not found");
            None
        }
    };
    let reached = found.is_some();
    let latest = found.or(known);
    // A failed lookup keeps the version known before and records when it was tried.
    let _ = write_json_atomic(
        &cache_path(home),
        &json!({ "latest": latest, "checkedAt": now, "found": reached }),
        0o600,
    );
    latest
}

/// Whether `kind` may be updated in place.
pub fn updatable(kind: Kind) -> Result<(), UpdateError> {
    if kind == Kind::Checkout {
        Err(UpdateError::Checkout)
    } else {
        Ok(())
    }
}
