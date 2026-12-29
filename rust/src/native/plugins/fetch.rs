//! Fetching a plugin or a marketplace into a folder, and taking over what was fetched.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use sha2::{Digest as _, Sha256, Sha512};

use super::source::{CATALOG, Source};
use crate::model::logger::redact;
use crate::model::paths::hex;
use crate::model::{pool, proc, spelling};
use crate::native::fetched::{bytes, git, unpacked};

const LIMIT: Duration = Duration::from_mins(10);
/// A plugin with more in it than this is none.
const FILES: usize = 20_000;
const BYTES: u64 = 256 << 20;
/// How much of a sum names a version.
const MARK: usize = 6;

/// The variables of the person's shell, with their logins for git.
pub(super) type Vars = Vec<(OsString, OsString)>;

/// A folder to fetch into, in `beside`, that is gone after `work`.
pub(super) async fn in_scratch<R, F: Future<Output = Result<R, String>>>(
    beside: &Path,
    work: impl FnOnce(PathBuf) -> F,
) -> Result<R, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "part-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let at = beside.join(name);
    let new = at.clone();
    let made = pool::blocking(move || std::fs::create_dir_all(new)).await;
    made.map_err(|error| format!("{}: {error}", at.display()))?;
    let done = work(at.clone()).await;
    pool::blocking(move || drop(std::fs::remove_dir_all(at))).await;
    done
}

/// Fetch `source` into the empty folder `into`; the folder that it is in then.
pub(super) async fn fetched(source: &Source, into: &Path, vars: &Vars) -> Result<PathBuf, String> {
    match source {
        Source::Folder { path } => Ok(path.clone()),
        Source::Git { url, of, path } => {
            let git = Git { into, vars };
            git.cloned(url, of.as_deref(), path.as_deref()).await?;
            Ok(path
                .as_ref()
                .map_or_else(|| into.to_owned(), |path| into.join(path)))
        }
        Source::Npm {
            package,
            version,
            registry,
        } => npm(package, version, registry, into).await,
        Source::Zip { url, sha256 } => {
            let all = bytes(url).await?;
            let sum = hex(&Sha256::digest(&all));
            if sha256.as_ref().is_some_and(|wanted| *wanted != sum) {
                return Err(format!("{url} is not the file that it should be."));
            }
            laid_out(all, into, "fetched.zip").await
        }
        Source::Catalog { url } => {
            let (all, at) = (bytes(url).await?, into.join(CATALOG));
            written(all, at).await?;
            Ok(into.to_owned())
        }
        Source::Within { .. } | Source::Inline { .. } => {
            Err(format!("{} is not fetched by itself.", source.words()))
        }
    }
}

async fn written(all: Vec<u8>, at: PathBuf) -> Result<(), String> {
    let write = move || {
        std::fs::create_dir_all(at.parent().unwrap_or(&at))?;
        std::fs::write(&at, all)
    };
    let done: std::io::Result<()> = pool::blocking(write).await;
    done.map_err(|error| error.to_string())
}

/// Unpack an archive in `into`; the folder in it, where it has nothing else.
async fn laid_out(all: Vec<u8>, into: &Path, name: &str) -> Result<PathBuf, String> {
    let at = into.join(name);
    written(all, at.clone()).await?;
    unpacked(at).await?;
    let into = into.to_owned();
    let only = move || {
        let inner = std::fs::read_dir(&into).into_iter().flatten().flatten();
        let mut inner: Vec<PathBuf> = inner.map(|entry| entry.path()).collect();
        let last = inner.pop().filter(|at| inner.is_empty() && at.is_dir());
        last.unwrap_or(into)
    };
    Ok(pool::blocking(only).await)
}

/// What a registry says of a version.
#[derive(Deserialize)]
struct About {
    dist: Dist,
}

#[derive(Deserialize)]
struct Dist {
    tarball: String,
    integrity: String,
}

/// Where a registry says that a package is, and its sum.
fn dist(about: &[u8]) -> Option<(String, String)> {
    let about: About = serde_json::from_slice(about).ok()?;
    Some((about.dist.tarball, about.dist.integrity))
}

/// A package from its registry. Nothing of it runs, and what it depends on is not fetched.
async fn npm(package: &str, version: &str, registry: &str, into: &Path) -> Result<PathBuf, String> {
    let registry = registry.trim_end_matches('/');
    let address = format!("{registry}/{}/{version}", package.replace('/', "%2f"));
    let (tarball, sum) = dist(&bytes(&address).await?).ok_or_else(|| {
        format!("{address} does not say where the package is. Name an exact version.")
    })?;
    let all = bytes(&tarball).await?;
    let is = format!("sha512-{}", STANDARD.encode(Sha512::digest(&all)));
    if !sum.split_whitespace().any(|one| one == is) {
        return Err(format!("{tarball} is not the file that it should be."));
    }
    laid_out(all, into, "fetched.tgz").await
}

/// Whether it is the whole name of a commit.
fn is_commit(of: &str) -> bool {
    of.len() == 40 && of.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A repository that is being fetched.
struct Git<'a> {
    into: &'a Path,
    vars: &'a Vars,
}

impl Git<'_> {
    async fn run(&self, args: &[&str]) -> Result<(), String> {
        let mut command = git(self.vars.clone());
        command
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "advice.detachedHead=false",
                "-C",
            ])
            .arg(self.into)
            .args(args)
            .env("GIT_LFS_SKIP_SMUDGE", "1");
        let ran = proc::awaited(command, None, LIMIT).await;
        let ran = ran.map_err(|error| format!("git: {error}"))?;
        let why = || {
            let last = redact(ran.stderr.trim());
            let last: Vec<&str> = last.lines().rev().take(2).collect();
            last.into_iter().rev().collect::<Vec<_>>().join(" ")
        };
        if ran.ok { Ok(()) } else { Err(why()) }
    }

    async fn cloned(&self, url: &str, of: Option<&str>, path: Option<&str>) -> Result<(), String> {
        self.begun(url, path).await?;
        let mut got = self.got(of, path.is_some()).await;
        // Many have only a key there.
        let repo = url.strip_prefix("https://github.com/");
        if let Some(repo) = repo.filter(|_| got.is_err()) {
            let by_key = format!("git@github.com:{repo}");
            self.run(&["remote", "set-url", "origin", &by_key]).await?;
            got = self.got(of, path.is_some()).await.or(got);
        }
        let head = got.map_err(|why| {
            format!(
                "{url} is not fetched: {why}. Where it needs a sign-in, git here has to have it."
            )
        })?;
        self.checked_out(&head).await
    }

    /// An empty repository that knows where the other is, and which folder of it is wanted.
    async fn begun(&self, url: &str, path: Option<&str>) -> Result<(), String> {
        self.run(&["init", "-q"]).await?;
        self.run(&["remote", "add", "origin", url]).await?;
        let Some(path) = path else {
            return Ok(());
        };
        let only = format!("/{}/", path.trim_start_matches("./").trim_matches('/'));
        self.run(&["config", "remote.origin.promisor", "true"])
            .await?;
        self.run(&["sparse-checkout", "set", "--no-cone", &only])
            .await
    }

    async fn checked_out(&self, head: &str) -> Result<(), String> {
        self.run(&["checkout", "-q", "--detach", head]).await?;
        if !self.into.join(".gitmodules").is_file() {
            return Ok(());
        }
        self.run(&["submodule", "update", "--init", "-q", "--depth", "1"])
            .await
    }

    /// Get what is wanted and no history; what to check out.
    async fn got(&self, of: Option<&str>, in_part: bool) -> Result<String, String> {
        let wanted = of.unwrap_or("HEAD");
        let mut args = vec!["fetch", "-q", "--depth", "1"];
        args.extend(in_part.then_some("--filter=blob:none"));
        args.extend(["origin", wanted]);
        match self.run(&args).await {
            Ok(()) => Ok("FETCH_HEAD".to_owned()),
            // Some hosts hand out no single commit.
            Err(_) if is_commit(wanted) => {
                self.run(&["fetch", "-q", "origin"]).await?;
                Ok(wanted.to_owned())
            }
            Err(why) => Err(why),
        }
    }
}

/// A copy that is being made, and what was copied so far.
struct Copy {
    /// Nothing outside of this folder is taken along.
    root: PathBuf,
    files: usize,
    bytes: u64,
    sum: Sha256,
}

impl Copy {
    /// What `at` stands for: itself, or what a link in the same root leads to. A link to a folder that
    /// it is in itself leads nowhere.
    fn meant(&self, at: &Path) -> Option<PathBuf> {
        let real = spelling::real(at).ok()?;
        let is_ours = real.starts_with(&self.root) && (!at.is_symlink() || !at.starts_with(&real));
        is_ours.then_some(real)
    }

    fn folder(&mut self, from: &Path, to: &Path, within: &str) -> Result<(), String> {
        let failed = |error: std::io::Error| format!("{}: {error}", from.display());
        std::fs::create_dir_all(to).map_err(failed)?;
        let entries = std::fs::read_dir(from).map_err(failed)?;
        let mut names: Vec<OsString> = entries.flatten().map(|entry| entry.file_name()).collect();
        names.sort();
        for name in names.iter().filter(|name| *name != ".git") {
            let Some(at) = self.meant(&from.join(name)) else {
                continue;
            };
            let (to, within) = (
                to.join(name),
                format!("{within}/{}", name.to_string_lossy()),
            );
            if at.is_dir() {
                self.folder(&at, &to, &within)?;
            } else {
                self.file(&at, &to, &within).map_err(failed)?;
            }
            if self.files > FILES || self.bytes > BYTES {
                return Err(format!(
                    "{} is too large for a plugin.",
                    self.root.display()
                ));
            }
        }
        Ok(())
    }

    fn file(&mut self, from: &Path, to: &Path, within: &str) -> std::io::Result<()> {
        let all = std::fs::read(from)?;
        self.files += 1;
        self.bytes += all.len() as u64;
        self.sum.update(within);
        self.sum.update(Sha256::digest(&all));
        std::fs::write(to, all)?;
        std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
    }
}

/// Copy the folder `from` to `to` without what leads out of `root`; a name for exactly what is in it.
/// Blocking.
pub(super) fn copied(from: &Path, root: &Path, to: &Path) -> Result<String, String> {
    let real =
        |at: &Path| spelling::real(at).map_err(|_| format!("There is no folder {}.", at.display()));
    let (from, root) = (real(from)?, real(root)?);
    if !from.starts_with(&root) {
        return Err(format!("{} leads out of what it is in.", from.display()));
    }
    let mut copy = Copy {
        root,
        files: 0,
        bytes: 0,
        sum: Sha256::new(),
    };
    copy.folder(&from, to, "")?;
    let sum = copy.sum.finalize();
    Ok(hex(sum.get(..MARK).unwrap_or(&sum)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_takes_nothing_from_outside_and_is_known_by_what_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for (file, text) in [
            ("shop/kit/skills/a/SKILL.md", "a"),
            ("shop/kit/.git/HEAD", "x"),
            ("shop/shared/notes.md", "shared"),
            ("login", "secret"),
        ] {
            std::fs::create_dir_all(at(file).parent().unwrap()).unwrap();
            std::fs::write(at(file), text).unwrap();
        }
        #[cfg(unix)]
        for (to, link) in [
            ("shop/shared", "shop/kit/shared"),
            ("login", "shop/kit/login"),
            ("shop", "shop/kit/loop"),
        ] {
            std::os::unix::fs::symlink(at(to), at(link)).unwrap();
        }
        let first = copied(&at("shop/kit"), &at("shop"), &at("one")).unwrap();
        assert!(at("one/skills/a/SKILL.md").is_file());
        assert!(!at("one/.git").exists() && !at("one/login").exists() && !at("one/loop").exists());
        #[cfg(unix)]
        assert!(at("one/shared/notes.md").is_file() && !at("one/shared").is_symlink());
        let again = copied(&at("shop/kit"), &at("shop"), &at("two")).unwrap();
        assert_eq!(first, again);
        std::fs::write(at("shop/kit/skills/a/SKILL.md"), "b").unwrap();
        let other = copied(&at("shop/kit"), &at("shop"), &at("three")).unwrap();
        assert_ne!(first, other);
        let outside = copied(&at("shop/kit"), &at("shop/shared"), &at("four"));
        assert!(outside.unwrap_err().contains("leads out"));
    }
}
