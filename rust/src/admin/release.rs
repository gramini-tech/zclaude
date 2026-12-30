//! Finding and fetching a release: which asset this platform runs, the latest
//! release on GitHub (through `gh`, a token, or the public API), a download
//! checked against the release's `SHA256SUMS`.
//!
//! A release is a tag with one binary per platform named `cdeck-<target>`
//! (`.exe` on Windows) and a `SHA256SUMS` file in `sha256sum` format.

use std::cmp::Ordering;
use std::fs::File;
use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::hex;
use crate::model::web;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The repository releases are published to.
pub const REPO: &str = "gramini-tech/zclaude";
/// The checksum file every release carries.
pub const SUMS_ASSET: &str = "SHA256SUMS";
const DEFAULT_API: &str = "https://api.github.com";
/// The latest-release lookup: a stale cache must not hold a command or a page for long.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
/// A binary download (the release binary is some 6 MB; a slow link gets ten minutes).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// `gh auth status` and `gh api` are lookups too; a download through `gh` gets the download's limit.
const GH_TIMEOUT: Duration = Duration::from_secs(15);
/// A binary larger than this is refused (the release binary is about 6 MB).
const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SUMS_BYTES: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("no cdeck binary is published for {os} on {arch}")]
    UnsupportedPlatform { os: String, arch: String },
    #[error("no release has been published yet")]
    NoRelease,
    #[error("{0}")]
    Network(String),
    #[error("release {tag} has no asset named {name}")]
    NoAsset { tag: String, name: String },
    #[error("{SUMS_ASSET} of release {tag} does not list {name}, so it cannot be verified")]
    NoSum { tag: String, name: String },
    #[error(
        "the download of {name} does not match its checksum (expected {expected}, got {actual})"
    )]
    ChecksumMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("{name} is larger than {limit} bytes; refusing it")]
    TooLarge { name: String, limit: u64 },
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// The asset name for an operating system and CPU as Rust names them
/// (`macos`, `linux`, `windows`; `aarch64`, `x86_64`), or `None` where none is published.
/// Every Linux, whatever its libc, takes the static musl build.
#[must_use]
pub fn asset_name(os: &str, arch: &str) -> Option<String> {
    let target = match (os, arch) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        _ => return None,
    };
    let suffix = if os == "windows" { ".exe" } else { "" };
    Some(format!("cdeck-{target}{suffix}"))
}

/// The asset this binary's platform runs.
pub fn this_asset() -> Result<String, ReleaseError> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    asset_name(os, arch).ok_or_else(|| ReleaseError::UnsupportedPlatform {
        os: os.to_owned(),
        arch: arch.to_owned(),
    })
}

/// A version as `compare_versions` reads it: the numeric parts (`v1.2.3` is `[1, 2, 3]`) and
/// the pre-release identifiers (`1.2.3-rc.2+build` is `["rc", "2"]`; build metadata is ignored).
struct Version<'a> {
    numbers: Vec<u64>,
    pre: Vec<&'a str>,
}

fn version(text: &str) -> Version<'_> {
    let text = text.trim().trim_start_matches('v');
    let (core, rest) = text.split_once(['-', '+']).unwrap_or((text, ""));
    // The separator is not in `rest`: a `-` in the text starts a pre-release (up to any `+`),
    // a `+` alone starts build metadata.
    let pre = if text.as_bytes().get(core.len()) == Some(&b'-') {
        rest.split('+').next().unwrap_or("")
    } else {
        ""
    };
    Version {
        numbers: core.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
        pre: pre.split('.').filter(|p| !p.is_empty()).collect(),
    }
}

fn identifier(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        // Numeric identifiers compare as numbers and rank below alphanumeric ones (semver 11.4).
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// `Greater` when `a` is the newer version, in semver order: numbers first, then a
/// pre-release, which is older than the release of the same numbers (`0.7.0-rc.1` is older
/// than `0.7.0`, and `0.8.0-rc.1` than `0.8.0`, but newer than `0.7.9`).
#[must_use]
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (x, y) = (version(a), version(b));
    (0..x.numbers.len().max(y.numbers.len()))
        .map(|i| {
            x.numbers
                .get(i)
                .unwrap_or(&0)
                .cmp(y.numbers.get(i).unwrap_or(&0))
        })
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
        .then_with(|| match (x.pre.is_empty(), y.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => x
                .pre
                .iter()
                .zip(&y.pre)
                .map(|(a, b)| identifier(a, b))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| x.pre.len().cmp(&y.pre.len())),
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// The API's address for the asset (needs `Accept: application/octet-stream`).
    pub api_url: Option<String>,
    /// The public download address.
    pub download_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// The tag without its `v`.
    #[must_use]
    pub fn version(&self) -> &str {
        self.tag.trim_start_matches('v')
    }

    fn asset(&self, name: &str) -> Result<&Asset, ReleaseError> {
        self.assets
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| ReleaseError::NoAsset {
                tag: self.tag.clone(),
                name: name.to_owned(),
            })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        let assets = value
            .get("assets")?
            .as_array()?
            .iter()
            .filter_map(|a| {
                Some(Asset {
                    name: text(a, "name")?,
                    api_url: text(a, "url"),
                    download_url: text(a, "browser_download_url"),
                })
            })
            .collect();
        Some(Self {
            tag: text(value, "tag_name")?,
            assets,
        })
    }
}

/// Where releases come from.
#[derive(Debug, Clone)]
pub enum Source {
    /// The GitHub CLI, signed in: works for a private repository.
    Gh(PathBuf),
    /// The REST API at `base`, with a token when one is set.
    Http { base: String, token: Option<String> },
}

impl Source {
    /// `CDECK_RELEASES_URL` (a mirror or a test server) wins; then `gh` when it is
    /// installed and signed in; then `GH_TOKEN` or `GITHUB_TOKEN`; then the public API.
    #[must_use]
    pub fn pick(env: &Env) -> Self {
        if let Some(base) = env.pick("CDECK_RELEASES_URL") {
            return Self::Http {
                base: base.trim_end_matches('/').to_owned(),
                token: token(env, base),
            };
        }
        if let Some(gh) = env.program("gh")
            && gh_signed_in(&gh)
        {
            return Self::Gh(gh);
        }
        Self::Http {
            base: DEFAULT_API.to_owned(),
            token: token(env, DEFAULT_API),
        }
    }

    /// The newest published release.
    pub fn latest(&self) -> Result<Release, ReleaseError> {
        let path = format!("repos/{REPO}/releases/latest");
        let body = match self {
            Self::Gh(gh) => {
                let out = run_gh(gh, &["api", &path], GH_TIMEOUT)?;
                if !out.ok {
                    let text = out.stderr;
                    return Err(if text.contains("404") {
                        ReleaseError::NoRelease
                    } else {
                        ReleaseError::Network(format!("gh api failed: {}", text.trim()))
                    });
                }
                out.stdout
            }
            Self::Http { base, token } => {
                let response = http_client(LOOKUP_TIMEOUT)?
                    .get(format!("{base}/{path}"))
                    .header("Accept", "application/vnd.github+json")
                    .headers(auth(token.as_deref()))
                    .send()
                    .map_err(|e| network(&e))?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Err(ReleaseError::NoRelease);
                }
                response
                    .error_for_status()
                    .map_err(|e| network(&e))?
                    .bytes()
                    .map_err(|e| network(&e))?
                    .to_vec()
            }
        };
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| Release::from_json(&v))
            .ok_or_else(|| {
                ReleaseError::Network("the release lookup did not answer with a release".into())
            })
    }

    /// `asset` of `release` written to `dest`, at most `limit` bytes; the SHA-256 of what was written.
    fn download(
        &self,
        release: &Release,
        name: &str,
        dest: &Path,
        limit: u64,
    ) -> Result<String, ReleaseError> {
        let asset = release.asset(name)?;
        match self {
            Self::Gh(gh) => {
                let dir = dest.parent().unwrap_or(Path::new("."));
                let scratch = dir.join(format!(".gh-{}-{}", std::process::id(), name));
                std::fs::create_dir_all(&scratch)?;
                let out = run_gh(
                    gh,
                    &[
                        "release",
                        "download",
                        &release.tag,
                        "-R",
                        REPO,
                        "-p",
                        name,
                        "-D",
                        &scratch.to_string_lossy(),
                        "--clobber",
                    ],
                    DOWNLOAD_TIMEOUT,
                );
                let moved = out.and_then(|out| {
                    if out.ok {
                        let file = scratch.join(name);
                        if !file.is_file() {
                            return Err(ReleaseError::Network(format!(
                                "gh release download did not produce {name}"
                            )));
                        }
                        std::fs::rename(&file, dest).map_err(ReleaseError::from)
                    } else {
                        Err(ReleaseError::Network(format!(
                            "gh release download failed: {}",
                            out.stderr.trim()
                        )))
                    }
                });
                let _ = std::fs::remove_dir_all(&scratch);
                moved?;
                let size = std::fs::metadata(dest)?.len();
                if size > limit {
                    let _ = std::fs::remove_file(dest);
                    return Err(ReleaseError::TooLarge {
                        name: name.to_owned(),
                        limit,
                    });
                }
                sha256_file(dest).map_err(ReleaseError::from)
            }
            Self::Http { token, .. } => {
                let (first, second) = if token.is_some() {
                    (&asset.api_url, &asset.download_url)
                } else {
                    (&asset.download_url, &asset.api_url)
                };
                let url =
                    first
                        .as_ref()
                        .or(second.as_ref())
                        .ok_or_else(|| ReleaseError::NoAsset {
                            tag: release.tag.clone(),
                            name: name.to_owned(),
                        })?;
                let response = http_client(DOWNLOAD_TIMEOUT)?
                    .get(url)
                    .header("Accept", "application/octet-stream")
                    .headers(auth(token.as_deref()))
                    .send()
                    .map_err(|e| network(&e))?
                    .error_for_status()
                    .map_err(|e| network(&e))?;
                save_hashed(response, dest, limit, name)
            }
        }
    }
}

/// `GH_TOKEN` or `GITHUB_TOKEN`, for the GitHub API only: a mirror named by
/// `CDECK_RELEASES_URL` is asked without it, so the token never reaches another host.
fn token(env: &Env, base: &str) -> Option<String> {
    (base == DEFAULT_API)
        .then(|| env.pick("GH_TOKEN").or_else(|| env.pick("GITHUB_TOKEN")))
        .flatten()
        .map(str::to_owned)
}

/// The error as a person reads it: reqwest's builder errors name no cause in their `Display`
/// (`builder error` alone for a relative asset address), so the cause is added here.
fn network(error: &reqwest::Error) -> ReleaseError {
    let cause = std::error::Error::source(error)
        .map(|source| format!(" ({source})"))
        .unwrap_or_default();
    ReleaseError::Network(format!("could not reach GitHub: {error}{cause}"))
}

fn http_client(timeout: Duration) -> Result<reqwest::blocking::Client, ReleaseError> {
    web::waiting()
        .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .timeout(timeout)
        .build()
        .map_err(|e| network(&e))
}

fn auth(token: Option<&str>) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(value) =
        token.and_then(|t| reqwest::header::HeaderValue::from_str(&format!("Bearer {t}")).ok())
    {
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    headers
}

/// What one `gh` run said; a service manager's answer is data, so a failure carries `ok: false`.
#[derive(Debug)]
struct GhRan {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
}

/// Run `gh` with `args`, killed when it outlives `limit`.
fn run_gh(gh: &Path, args: &[&str], limit: Duration) -> Result<GhRan, ReleaseError> {
    let mut command = Command::new(gh);
    command.args(args).env("GH_PROMPT_DISABLED", "1");
    // Its own process group, so the limit ends anything gh started as well as gh.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let ran = crate::model::proc::run(&mut command, None, limit)
        .map_err(|e| ReleaseError::Network(format!("could not run gh: {e}")))?;
    if ran.timed_out {
        return Err(ReleaseError::Network(format!(
            "gh {} did not answer in {} seconds",
            args.first().copied().unwrap_or_default(),
            limit.as_secs()
        )));
    }
    Ok(GhRan {
        ok: ran.ok,
        stdout: ran.stdout.into_bytes(),
        stderr: ran.stderr,
    })
}

fn gh_signed_in(gh: &Path) -> bool {
    run_gh(gh, &["auth", "status"], GH_TIMEOUT).is_ok_and(|ran| ran.ok)
}

/// Writes through to a file while hashing and counting.
struct Hashing<W: Write> {
    inner: W,
    hasher: Sha256,
    written: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(buf.get(..n).unwrap_or_default());
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn save_hashed(
    mut body: impl io::Read,
    dest: &Path,
    limit: u64,
    name: &str,
) -> Result<String, ReleaseError> {
    let mut sink = Hashing {
        inner: File::create(dest)?,
        hasher: Sha256::new(),
        written: 0,
    };
    let copied = io::copy(&mut (&mut body).take(limit + 1), &mut sink);
    let result =
        copied.map_err(|e| ReleaseError::Network(format!("the download of {name} broke off: {e}")));
    if result.is_err() || sink.written > limit {
        let _ = std::fs::remove_file(dest);
        result?;
        return Err(ReleaseError::TooLarge {
            name: name.to_owned(),
            limit,
        });
    }
    // The file on disk is either whole or gone: a failed flush leaves nothing to verify against later.
    if let Err(error) = sink.inner.sync_all() {
        let _ = std::fs::remove_file(dest);
        return Err(error.into());
    }
    Ok(hex(&sink.hasher.finalize()))
}

/// The SHA-256 of a file, as lowercase hex.
fn sha256_file(path: &Path) -> io::Result<String> {
    let mut sink = Hashing {
        inner: io::sink(),
        hasher: Sha256::new(),
        written: 0,
    };
    io::copy(&mut File::open(path)?, &mut sink)?;
    Ok(hex(&sink.hasher.finalize()))
}

/// The checksum a `sha256sum`-format listing gives for `name` (`<hex>  <name>` or `<hex> *<name>`).
#[must_use]
pub fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| sum.to_ascii_lowercase())
    })
}

/// Download `name` from `release` into `dest` and keep it only when it matches the
/// release's `SHA256SUMS`. A mismatch, a missing entry or a missing sums file deletes `dest`.
pub fn fetch_verified(
    source: &Source,
    release: &Release,
    name: &str,
    dest: &Path,
) -> Result<(), ReleaseError> {
    let sums_path = dest.with_extension("sums.tmp");
    source.download(release, SUMS_ASSET, &sums_path, MAX_SUMS_BYTES)?;
    let sums = std::fs::read_to_string(&sums_path);
    let _ = std::fs::remove_file(&sums_path);
    let expected = checksum_for(&sums?, name).ok_or_else(|| ReleaseError::NoSum {
        tag: release.tag.clone(),
        name: name.to_owned(),
    })?;
    let actual = source.download(release, name, dest, MAX_BINARY_BYTES)?;
    if actual != expected {
        let _ = std::fs::remove_file(dest);
        return Err(ReleaseError::ChecksumMismatch {
            name: name.to_owned(),
            expected,
            actual,
        });
    }
    Ok(())
}

/// This version's program for Linux on this processor, put at `dest`, for containers on a machine
/// that is no Linux. Those of other versions beside it go.
pub fn fetch_for_linux(env: &Env, dest: &Path) -> Result<(), ReleaseError> {
    let arch = std::env::consts::ARCH;
    let asset = asset_name("linux", arch).ok_or_else(|| ReleaseError::UnsupportedPlatform {
        os: "linux".to_owned(),
        arch: arch.to_owned(),
    })?;
    let source = Source::pick(env);
    let release = source.latest()?;
    if release.version() != env!("CARGO_PKG_VERSION") {
        return Err(ReleaseError::NoRelease);
    }
    let folder = dest.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(folder)?;
    let staged = dest.with_extension(format!("{}.tmp", std::process::id()));
    fetch_verified(&source, &release, &asset, &staged)?;
    crate::admin::update::make_executable(&staged)?;
    std::fs::rename(&staged, dest)?;
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    for entry in std::fs::read_dir(folder)?.flatten() {
        let is_other = name(&entry.path()).starts_with("cdeck-linux-") && entry.path() != dest;
        if is_other {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_gets_its_own_asset() {
        let cases = [
            ("macos", "aarch64", "cdeck-aarch64-apple-darwin"),
            ("macos", "x86_64", "cdeck-x86_64-apple-darwin"),
            ("linux", "x86_64", "cdeck-x86_64-unknown-linux-musl"),
            ("linux", "aarch64", "cdeck-aarch64-unknown-linux-musl"),
            ("windows", "x86_64", "cdeck-x86_64-pc-windows-msvc.exe"),
        ];
        for (os, arch, want) in cases {
            assert_eq!(asset_name(os, arch).as_deref(), Some(want), "{os} {arch}");
        }
        assert_eq!(asset_name("windows", "aarch64"), None);
        assert_eq!(asset_name("freebsd", "x86_64"), None);
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        assert_eq!(compare_versions("0.7.0", "0.6.9"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.10.0", "0.9.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "0.2.0"), Ordering::Less);
    }

    #[test]
    fn a_prerelease_is_older_than_its_release_and_ordered_among_its_own() {
        assert_eq!(compare_versions("0.7.0", "0.7.0-rc.1"), Ordering::Greater);
        assert_eq!(
            compare_versions("0.7.0-rc.2", "0.7.0-rc.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("0.7.0-rc.1", "0.7.0-rc.1+build.5"),
            Ordering::Equal
        );
        assert_eq!(compare_versions("0.7.0+build.5", "0.7.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.8.0-rc.1", "0.7.9"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.0.0-alpha", "1.0.0-alpha.1"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0-alpha.1", "1.0.0-beta.2"),
            Ordering::Less
        );
        assert_eq!(compare_versions("1.0.0-1", "1.0.0-alpha"), Ordering::Less);
        assert_eq!(compare_versions("v0.7.0-rc.1", "0.7.0"), Ordering::Less);
    }

    #[test]
    fn a_checksum_is_found_in_sha256sum_output() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!("{a}  cdeck-x\n{b} *cdeck-y.exe\nshort  cdeck-z\n");
        assert_eq!(checksum_for(&sums, "cdeck-x"), Some(a));
        assert_eq!(checksum_for(&sums, "cdeck-y.exe"), Some("b".repeat(64)));
        assert_eq!(checksum_for(&sums, "cdeck-z"), None);
        assert_eq!(checksum_for(&sums, "missing"), None);
    }

    #[test]
    fn a_release_is_read_from_the_apis_json() {
        let json: Value = serde_json::from_str(
            r#"{"tag_name":"v0.7.0","assets":[{"name":"SHA256SUMS","url":"u1","browser_download_url":"b1"},{"name":"cdeck-x"}]}"#,
        )
        .unwrap();
        let release = Release::from_json(&json).unwrap();
        assert_eq!(release.version(), "0.7.0");
        assert_eq!(release.assets.len(), 2);
        assert_eq!(release.asset("cdeck-x").unwrap().api_url, None);
        assert!(matches!(
            release.asset("nope"),
            Err(ReleaseError::NoAsset { .. })
        ));
        assert!(Release::from_json(&serde_json::json!({"assets": []})).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_gh_that_does_not_answer_within_its_limit_is_a_network_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        std::fs::write(&gh, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let error = run_gh(&gh, &["api", "x"], Duration::from_millis(300)).unwrap_err();
        assert!(matches!(error, ReleaseError::Network(_)), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "gh was killed at its limit"
        );
    }

    #[test]
    fn the_source_follows_the_environment() {
        let mirror = Env::from_pairs([("CDECK_RELEASES_URL", "http://h:1/"), ("GH_TOKEN", "t")]);
        assert!(matches!(
            Source::pick(&mirror),
            Source::Http { ref base, ref token } if base == "http://h:1" && token.is_none()
        ));
        let github = Env::from_pairs([("PATH", "/nonexistent"), ("GITHUB_TOKEN", "t")]);
        assert!(matches!(
            Source::pick(&github),
            Source::Http { ref base, token: Some(_) } if base == DEFAULT_API
        ));
        let none = Env::from_pairs([("PATH", "/nonexistent")]);
        assert!(matches!(
            Source::pick(&none),
            Source::Http { token: None, .. }
        ));
    }
}
