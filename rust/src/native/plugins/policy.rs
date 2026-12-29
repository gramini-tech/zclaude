//! Where plugins may come from, as whoever looks after a machine says: `strictKnownMarketplaces`
//! and `blockedMarketplaces`. No other settings count for this.

use regex::Regex;
use serde_json::Value;

use super::source::Source;
use crate::model::pool;
use crate::native::boot::Places;
use crate::native::boot::settings::{Level, Settings};

#[derive(Debug, Default)]
pub(super) struct Policy {
    /// `None`: from anywhere.
    allowed: Option<Vec<Value>>,
    blocked: Vec<Value>,
}

impl Policy {
    pub(super) async fn here(at: &Places) -> Result<Self, String> {
        let at = at.clone();
        let settings = pool::blocking(move || Settings::read(&at)).await;
        Ok(Self::of(&settings.map_err(|fault| fault.to_string())?))
    }

    pub(super) fn of(settings: &Settings) -> Self {
        let list = |key: &str| {
            let machine = settings.layers.iter().rev();
            let mut machine = machine.filter(|layer| layer.level == Level::Managed);
            let said = machine.find_map(|layer| layer.value.get(key)?.as_array());
            said.cloned()
        };
        Self {
            allowed: list("strictKnownMarketplaces"),
            blocked: list("blockedMarketplaces").unwrap_or_default(),
        }
    }

    pub(super) fn lets(&self, source: &Source) -> Result<(), String> {
        let is_in = |list: &[Value]| list.iter().any(|entry| is_about(entry, source));
        let is_fine = !is_in(&self.blocked) && self.allowed.as_deref().is_none_or(is_in);
        let why = || {
            format!(
                "Whoever looks after this machine does not let plugins come from {}.",
                source.words()
            )
        };
        is_fine.then_some(()).ok_or_else(why)
    }
}

/// `host/path` of an address, the same for every way to write it.
fn place(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split_once('@').map_or(rest, |(_, rest)| rest);
    let rest = rest.replacen(':', "/", 1).to_lowercase();
    rest.trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned()
}

/// Whether an entry of either list names the place `source`.
fn is_about(entry: &Value, source: &Source) -> bool {
    let word = |key: &str| entry.get(key).and_then(Value::as_str);
    let fits = |key: &str, text: &str| {
        let like = word(key).and_then(|like| Regex::new(like).ok());
        like.is_some_and(|like| like.is_match(text))
    };
    let (url, of) = match source {
        Source::Folder { path } => {
            let path = path.to_string_lossy();
            return word("path") == Some(&path) || fits("pathPattern", &path);
        }
        Source::Git { url, of, .. } => (url.as_str(), of.as_deref()),
        Source::Zip { url, .. } | Source::Catalog { url } => (url.as_str(), None),
        Source::Npm { registry, .. } => (registry.as_str(), None),
        // Its marketplace was judged.
        Source::Within { .. } | Source::Inline { .. } => return true,
    };
    let is_at = place(url);
    let host = is_at.split('/').next().unwrap_or_default();
    let is_of = word("ref").is_none_or(|wanted| of == Some(wanted));
    let named = |name: &str| match name.strip_suffix("/*") {
        Some(owner) => is_at.starts_with(&format!("github.com/{}/", owner.to_lowercase())),
        None => is_at == format!("github.com/{}", name.to_lowercase()),
    };
    let is_named = word("repo").is_some_and(named)
        || word("url").is_some_and(|url| place(url) == is_at)
        || fits("hostPattern", host);
    is_named && is_of
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_machine_says_where_plugins_come_from() {
        let policy = Policy {
            allowed: Some(vec![
                json!({ "source": "github", "repo": "Shop/*" }),
                json!({ "source": "git", "url": "https://git.example/kit.git", "ref": "v1" }),
                json!({ "source": "hostPattern", "hostPattern": "^in\\.example$" }),
                json!({ "source": "pathPattern", "pathPattern": "^/opt/" }),
            ]),
            blocked: vec![json!({ "source": "github", "repo": "shop/bad" })],
        };
        let git = |url: &str, of: Option<&str>| Source::Git {
            url: url.to_owned(),
            of: of.map(str::to_owned),
            path: None,
        };
        let folder = |path: &str| Source::Folder { path: path.into() };
        for (source, is_fine) in [
            (git("https://github.com/shop/kit.git", None), true),
            (git("git@github.com:shop/kit.git", None), true),
            (git("https://github.com/shop/bad", None), false),
            (git("https://github.com/other/kit", None), false),
            (git("https://git.example/kit", Some("v1")), true),
            (git("https://git.example/kit", None), false),
            (git("ssh://git@in.example/a/b", None), true),
            (folder("/opt/kit"), true),
            (folder("/home/kit"), false),
        ] {
            assert_eq!(policy.lets(&source).is_ok(), is_fine, "{source:?}");
        }
        assert!(Policy::default().lets(&folder("/x")).is_ok());
    }
}
