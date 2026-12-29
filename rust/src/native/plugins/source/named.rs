//! What the files of Claude Code's form say of the place of a plugin or a marketplace.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{NPM, Source, inside, package};

/// The words of an entry's source.
struct Says<'a>(&'a Value);

impl Says<'_> {
    fn word(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    fn has(&self, key: &str) -> Result<&str, String> {
        self.word(key)
            .ok_or_else(|| format!("Its source has no `{key}`."))
    }

    fn kind(&self) -> &str {
        self.word("source").unwrap_or_default()
    }

    /// The repository at `address`, and the commit, branch or tag that is wanted.
    fn repository(&self, address: &str) -> Result<Source, String> {
        let of = self.word("sha").or_else(|| self.word("ref"));
        Source::git(self.has(address)?, of, None)
    }

    /// The same, of which only a folder may be wanted.
    fn part(&self, address: &str) -> Result<Source, String> {
        let of = self.word("sha").or_else(|| self.word("ref"));
        Source::git(self.has(address)?, of, self.word("path"))
    }

    fn npm(&self) -> Result<Source, String> {
        let (package, version) = package(self.has("package")?);
        let version = self.word("version").unwrap_or(&version).to_owned();
        let registry = self.word("registry").unwrap_or(NPM).to_owned();
        Ok(Source::Npm {
            package,
            version,
            registry,
        })
    }

    fn archive(&self) -> Result<Source, String> {
        let url = self.has("url")?.to_owned();
        let sha256 = self.word("sha256").map(str::to_owned);
        Ok(Source::Zip { url, sha256 })
    }

    fn catalog(&self) -> Result<Source, String> {
        let url = self.has("url")?.to_owned();
        Ok(Source::Catalog { url })
    }

    /// The folder of a marketplace whose list is named: it lies in a folder of its own there.
    fn of_file(&self) -> Result<Source, String> {
        let file = Path::new(self.has("path")?);
        Source::folder(file.ancestors().nth(2).unwrap_or(file))
    }
}

/// A folder of the marketplace itself. `root` is where bare names are looked up.
fn within(path: &str, root: Option<&str>) -> Result<Source, String> {
    let is_bare = !path.starts_with('.') && !path.contains('/');
    let whole = root.filter(|_| is_bare);
    let whole = whole.map(|root| format!("{}/{path}", root.trim_end_matches('/')));
    let path = whole.unwrap_or_else(|| path.to_owned());
    let place: Option<PathBuf> = inside(&path);
    let why = format!("Its folder {path:?} is outside of its marketplace.");
    place.map(|_| Source::Within { path }).ok_or(why)
}

/// Where a marketplace's entry says that its plugin is.
pub(in crate::native::plugins) fn of_plugin(
    value: &Value,
    root: Option<&str>,
) -> Result<Source, String> {
    if let Some(path) = value.as_str() {
        return within(path, root);
    }
    let says = Says(value);
    match says.kind() {
        "github" => says.part("repo"),
        "url" | "git-subdir" => says.part("url"),
        "npm" => says.npm(),
        "archive" => says.archive(),
        "command" => {
            Err("A command of its own puts it together, which cdeck does not run.".to_owned())
        }
        kind => Err(format!(
            "cdeck does not know the kind of source {kind:?} yet."
        )),
    }
}

/// Where the settings, or Claude Code's record, say that a marketplace is.
pub(in crate::native::plugins) fn of_market(value: &Value) -> Result<Source, String> {
    let says = Says(value);
    match says.kind() {
        "github" => says.repository("repo"),
        "git" => says.repository("url"),
        "url" => says.catalog(),
        "directory" => Source::folder(Path::new(says.has("path")?)),
        "file" => says.of_file(),
        "settings" => Ok(Source::Inline {
            says: value.clone(),
        }),
        kind => Err(format!(
            "cdeck does not know the kind of marketplace {kind:?} yet."
        )),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn git(url: &str, of: Option<&str>, path: Option<&str>) -> Source {
        Source::Git {
            url: url.to_owned(),
            of: of.map(str::to_owned),
            path: path.map(str::to_owned),
        }
    }

    #[test]
    fn a_marketplace_names_its_plugins_places() {
        let of = |value| of_plugin(&value, Some("./plugins"));
        let within = |path: &str| {
            Ok(Source::Within {
                path: path.to_owned(),
            })
        };
        assert_eq!(of(json!("./a/b")), within("./a/b"));
        assert_eq!(of(json!("a")), within("./plugins/a"));
        assert!(of(json!("../a")).is_err());
        let sha = "0123456789012345678901234567890123456789";
        assert_eq!(
            of(
                json!({ "source": "git-subdir", "url": "shop/kit", "path": "p/x", "ref": "main", "sha": sha })
            ),
            Ok(git(
                "https://github.com/shop/kit.git",
                Some(sha),
                Some("p/x")
            ))
        );
        let command = of(json!({ "source": "command", "command": "make-it" }));
        assert!(command.unwrap_err().contains("does not run"));
    }
}
