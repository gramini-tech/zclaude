//! Where a session is to work, as whoever opens it says it, and what was made there for it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ids::SessionId;
use crate::model::paths::hex;
use crate::model::spelling::slug;

/// In the person's folder: where sessions work that belong to no project.
const OWN: &str = "cdeck";
/// So many letters of a session's id end the name of its folder there.
const SHORT: usize = 8;

/// The end of such a name for the session `id`.
fn short(id: &str) -> String {
    let short: String = id.chars().take(SHORT).collect();
    if is_short(&short) {
        short
    } else {
        // One that a test or another program chose.
        format!("{:0<SHORT$}", hex(id.as_bytes()))
            .chars()
            .take(SHORT)
            .collect()
    }
}

/// A folder beside `folder`, for the work of the session `id`.
#[must_use]
pub fn beside(folder: &Path, id: &SessionId) -> PathBuf {
    let mut named = folder.as_os_str().to_owned();
    named.push(format!("-{}", short(id.as_str())));
    named.into()
}

fn is_short(end: &str) -> bool {
    let is_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    end.len() == SHORT && end.bytes().all(is_hex)
}

/// The folder of its own that the session `id` gets, named after `called`.
#[must_use]
pub fn own(called: &str, id: &SessionId) -> PathBuf {
    format!("~/{OWN}/{}-{}", slug(called), short(id.as_str())).into()
}

/// What the project in `folder`, on any machine, is called: as the folder is. A session with a folder
/// of its own belongs to none.
#[must_use]
pub fn project_of(folder: &Path) -> Option<String> {
    let whole = folder.to_string_lossy();
    let mut parts = whole
        .split(['/', '\\'])
        .rev()
        .filter(|part| !part.is_empty());
    let name = parts.next()?;
    let end = name.rsplit_once('-').map(|(_, end)| end);
    let is_own = parts.next() == Some(OWN) && end.is_some_and(is_short);
    (!is_own).then(|| name.to_owned())
}

/// Where a project is cloned from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl Origin {
    /// The same for every way to write one address: over ssh or https, with `.git` or without.
    #[must_use]
    pub fn key(&self) -> String {
        let url = self.url.trim();
        let (host, path) = match url.split_once("://") {
            Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
            None => url.split_once(':').unwrap_or(("", url)),
        };
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host).to_lowercase();
        let path = path.trim_matches('/');
        format!("{host}/{}", path.strip_suffix(".git").unwrap_or(path))
    }

    /// The same without a branch: the one that the remote has for its own.
    #[must_use]
    pub fn anywhere(&self) -> Self {
        Self {
            url: self.url.clone(),
            branch: None,
        }
    }

    /// What the repository is called.
    #[must_use]
    pub fn name(&self) -> String {
        let key = self.key();
        key.rsplit('/').next().unwrap_or_default().to_owned()
    }
}

/// A repository on GitHub that is still to be made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub owner: String,
    pub name: String,
    /// Everybody may see it.
    #[serde(default)]
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Ground {
    /// A folder of its own, which its machine makes and names after `called`.
    None {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        called: Option<String>,
    },
    /// A folder where work was done before, `~/` in front being the person's own on that machine; or
    /// the name of the project.
    Known {
        project: String,
        /// Where it is cloned from, for a machine that does not have the folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Origin>,
    },
    Address {
        address: String,
    },
    Folder {
        folder: PathBuf,
        /// Only where nothing is yet.
        #[serde(default)]
        fresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repository: Option<Repository>,
    },
}

impl Ground {
    /// A folder that is there.
    #[must_use]
    pub fn at(folder: &Path) -> Self {
        Self::Known {
            project: folder.to_string_lossy().into_owned(),
            from: None,
        }
    }
}

/// What its machine did in the folder before the session began, and what it could not do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Laid {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub did: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<Undone>,
}

impl Laid {
    /// `None` where there is nothing to tell.
    #[must_use]
    pub fn told(self) -> Option<Box<Self>> {
        let is_plain = self.did.is_empty() && self.failed.is_none();
        (!is_plain).then(|| Box::new(self))
    }
}

/// A step that failed while the work can begin all the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undone {
    pub why: String,
    /// The command that does it, for another try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn origin(url: &str) -> Origin {
        Origin {
            url: url.into(),
            branch: None,
        }
    }

    #[test]
    fn one_repository_has_one_key_however_its_address_is_written() {
        let key = origin("https://Example.com/a/shop.git").key();
        assert_eq!(key, "example.com/a/shop");
        for url in [
            "git@example.com:a/shop.git",
            "ssh://git@example.com:22/a/shop",
            "https://example.com/a/shop/",
            "https://me:secret@example.com/a/shop.git",
        ] {
            assert_eq!(origin(url).key(), key, "{url}");
            assert_eq!(origin(url).name(), "shop");
        }
        for url in ["git@example.com:b/shop.git", "https://other.com/a/shop"] {
            assert_ne!(origin(url).key(), key, "{url}");
        }
    }

    #[test]
    fn a_project_is_called_as_its_folder_and_a_folder_of_its_own_is_none() {
        let called = |folder: &str| project_of(Path::new(folder));
        assert_eq!(called("/w/shop/").as_deref(), Some("shop"));
        assert_eq!(called(r"C:\w\shop").as_deref(), Some("shop"));
        assert_eq!(
            called("/w/cdeck/my-notebook").as_deref(),
            Some("my-notebook")
        );
        assert_eq!(called("/w/shop-0a1b2c3d").as_deref(), Some("shop-0a1b2c3d"));
        assert_eq!(called("/"), None);
        for id in ["0a1b2c3d4e5f", "t1", "Zoë"] {
            let own = own("Plan the trip", &id.into());
            let name = own.to_str().unwrap();
            assert!(name.starts_with("~/cdeck/plan-the-trip-"), "{name}");
            assert_eq!(project_of(&own), None, "{name}");
        }
    }

    #[test]
    fn the_page_names_a_ground_by_what_it_is() {
        let read = |ground| serde_json::from_value::<Ground>(ground).unwrap();
        assert_eq!(read(json!({"is": "none"})), Ground::None { called: None });
        assert_eq!(
            read(json!({"is": "known", "project": "/w/shop"})),
            Ground::at(Path::new("/w/shop"))
        );
        let made = json!({"is": "folder", "folder": "~/code/tides", "fresh": true,
            "repository": {"owner": "den", "name": "tides", "open": false}});
        assert_eq!(json!(read(made.clone())), made);
    }
}
