//! What a person types for the place of a plugin or a marketplace.

use std::path::Path;

use super::{NPM, Source, is_short, package};
use crate::native::tools::resolve;

const HERE: [&str; 7] = ["./", "../", "/", "~/", ".\\", "..\\", "~\\"];

fn is_path(text: &str) -> bool {
    text == "." || HERE.iter().any(|start| text.starts_with(start)) || Path::new(text).is_absolute()
}

/// Whether an address leads to a file that ends so.
fn ends(address: &str, end: &str) -> bool {
    let is_web = address.starts_with("https://") || address.starts_with("http://");
    let path = address.split(['?', '#']).next().unwrap_or(address);
    is_web && path.to_lowercase().ends_with(end)
}

/// A repository, and the branch, tag or commit after `#`; after `@` too where it is written short.
fn parts(text: &str) -> (&str, Option<&str>) {
    let short = || text.split_once('@').filter(|(repo, _)| is_short(repo));
    let both = text.split_once('#').or_else(short);
    both.map_or((text, None), |(repo, of)| (repo, Some(of)))
}

/// The place that `text` names, in the folder `cwd`; `None` for what can only be a plugin's name.
pub(in crate::native::plugins) fn typed(text: &str, cwd: &Path) -> Result<Option<Source>, String> {
    let (repository, of) = parts(text);
    let url = text.to_owned();
    let source = if is_path(text) {
        Source::folder(&resolve(cwd, text))?
    } else if let Some(named) = text.strip_prefix("npm:") {
        let (package, version) = package(named);
        let registry = NPM.to_owned();
        Source::Npm {
            package,
            version,
            registry,
        }
    } else if ends(text, ".zip") {
        Source::Zip { url, sha256: None }
    } else if ends(text, ".json") {
        Source::Catalog { url }
    } else if is_short(repository) || repository.contains(':') {
        Source::git(repository, of, None)?
    } else {
        return Ok(None);
    };
    Ok(Some(source))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(url: &str, of: Option<&str>, path: Option<&str>) -> Source {
        Source::Git {
            url: url.to_owned(),
            of: of.map(str::to_owned),
            path: path.map(str::to_owned),
        }
    }

    #[test]
    fn what_a_person_types_is_a_place_or_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let typed = |text: &str| super::typed(text, dir.path());
        let hub = "https://github.com/shop/kit.git";
        for (text, is) in [
            ("shop/kit", git(hub, None, None)),
            ("shop/kit#v2", git(hub, Some("v2"), None)),
            ("shop/kit@v2", git(hub, Some("v2"), None)),
            (
                "git@h.example:a/b.git",
                git("git@h.example:a/b.git", None, None),
            ),
            (
                "https://h.example/a/b#x",
                git("https://h.example/a/b", Some("x"), None),
            ),
        ] {
            assert_eq!(typed(text), Ok(Some(is)), "{text}");
        }
        let zip = typed("https://h.example/kit.zip").unwrap();
        assert!(matches!(zip, Some(Source::Zip { .. })), "{zip:?}");
        let catalog = typed("https://h.example/marketplace.json").unwrap();
        assert!(
            matches!(catalog, Some(Source::Catalog { .. })),
            "{catalog:?}"
        );
        let npm = typed("npm:@shop/kit@1.2").unwrap().unwrap();
        assert_eq!(npm.words(), "npm @shop/kit@1.2");
        for name in ["kit", "kit@shop"] {
            assert_eq!(typed(name), Ok(None));
        }
        assert!(typed("./nowhere").is_err());
        assert!(typed("ext::sh -c x").is_err());
        assert!(typed("shop/kit#--upload-pack=x").is_err());
    }
}
