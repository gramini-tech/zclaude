//! Where a plugin or a marketplace comes from: what a person types, and what the files of Claude
//! Code's form say.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::native::fetched::is_address;

mod named;
mod typed;

pub(super) use named::{of_market, of_plugin};
pub(super) use typed::typed;

/// The list of its plugins in a marketplace's folder.
pub(super) const CATALOG: &str = ".claude-plugin/marketplace.json";
const NPM: &str = "https://registry.npmjs.org";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// On this machine. It is used where it is.
    Folder { path: PathBuf },
    Git {
        url: String,
        /// A branch, a tag or a commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<String>,
        /// The folder in the repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    Npm {
        package: String,
        version: String,
        registry: String,
    },
    Zip {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    /// The list of a marketplace alone, at an address.
    Catalog { url: String },
    /// A folder of the marketplace that names it.
    Within { path: String },
    /// Written out in the settings: nothing is fetched.
    Inline { says: Value },
}

/// Whether `text` is `owner/repo`.
fn is_short(text: &str) -> bool {
    let is_part = |part: &str| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        !part.is_empty() && !part.starts_with(['.', '-']) && part.chars().all(is_plain)
    };
    text.split_once('/')
        .is_some_and(|(owner, repo)| is_part(owner) && is_part(repo))
}

fn github(repo: &str) -> String {
    format!("https://github.com/{}.git", repo.trim_end_matches(".git"))
}

/// The address of a repository, also where it is written short.
fn repository(url: &str) -> Result<String, String> {
    let url = if is_short(url) {
        github(url)
    } else {
        url.to_owned()
    };
    let known = is_address(&url).then_some(url.clone());
    known.ok_or_else(|| format!("{url:?} is no address of a repository."))
}

/// A path that stays inside of what it is in.
pub(super) fn inside(path: &str) -> Option<PathBuf> {
    let path = path.replace('\\', "/");
    let is_plain = |part: Component<'_>| matches!(part, Component::Normal(_) | Component::CurDir);
    let path = PathBuf::from(path);
    path.components().all(is_plain).then_some(path)
}

/// A package's name and the version after it: `name`, `name@1.2` or `@owner/name@1.2`.
fn package(text: &str) -> (String, String) {
    let at = text.rfind('@').filter(|at| *at > 0);
    let parts = at.map(|at| text.split_at(at));
    let (name, version) = parts.unwrap_or((text, "@latest"));
    let version = version.trim_start_matches('@');
    (name.to_owned(), version.to_owned())
}

impl Source {
    fn folder(path: &Path) -> Result<Self, String> {
        let real = crate::model::spelling::real(path);
        let real = real.map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self::Folder { path: real })
    }

    fn git(url: &str, of: Option<&str>, path: Option<&str>) -> Result<Self, String> {
        let is_name = |name: &&str| !name.starts_with('-') && !name.contains(char::is_whitespace);
        if of.is_some_and(|of| !is_name(&of)) {
            return Err(format!("{url} has no branch, tag or commit of that name."));
        }
        if path.is_some_and(|path| inside(path).is_none()) {
            return Err(format!("{url} has no such folder."));
        }
        Ok(Self::Git {
            url: repository(url)?,
            of: of.filter(|of| !of.is_empty()).map(str::to_owned),
            path: path.map(str::to_owned),
        })
    }

    /// In a word or two, for a person.
    pub(super) fn words(&self) -> String {
        match self {
            Self::Folder { path } => path.display().to_string(),
            Self::Git { url, of, path } => {
                let path = path.as_ref().map(|path| format!(" {path}"));
                let of = of.as_ref().map(|of| format!(" ({of})"));
                format!(
                    "{url}{}{}",
                    path.unwrap_or_default(),
                    of.unwrap_or_default()
                )
            }
            Self::Npm {
                package, version, ..
            } => format!("npm {package}@{version}"),
            Self::Zip { url, .. } | Self::Catalog { url } => url.clone(),
            Self::Within { path } => path.clone(),
            Self::Inline { .. } => "the settings".to_owned(),
        }
    }
}
