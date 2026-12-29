//! Marketplaces: a list of plugins, each with the place that it comes from.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use super::fetch::{Vars, copied, fetched, in_scratch};
use super::list::{self, Market};
use super::policy::Policy;
use super::source::{self, CATALOG, Source};
use crate::model::folder::Whole;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::native::boot::Places;
use crate::native::boot::settings::{Settings, json_file};

/// More renamings of one plugin than this are a circle.
const RENAMED: usize = 10;

#[derive(Debug, Clone)]
pub(super) struct Shop {
    pub name: String,
    /// Its folder here.
    pub at: PathBuf,
    says: Value,
}

impl Shop {
    /// What the marketplace in the folder `at` has; `None` when it is none.
    pub(super) fn read(at: PathBuf) -> Result<Option<Self>, String> {
        let says = json_file(&at.join(CATALOG)).map_err(|fault| fault.to_string())?;
        Ok(says.and_then(|says| Self::of(says, at)))
    }

    fn of(says: Value, at: PathBuf) -> Option<Self> {
        let name = says.get("name")?.as_str()?.to_owned();
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        let is_name = !name.is_empty() && name.chars().all(is_plain);
        is_name.then_some(Self { name, at, says })
    }

    /// Its plugins, each with its name.
    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &Value)> {
        let all = self.says.get("plugins").and_then(Value::as_array);
        let all = all.into_iter().flatten();
        all.filter_map(|entry| Some((entry.get("name")?.as_str()?, entry)))
    }

    /// The entry of the plugin `name`, also by a name that it had.
    pub(super) fn entry(&self, name: &str) -> Option<&Value> {
        let mut name = name;
        for _ in 0..RENAMED {
            if let Some((_, entry)) = self.entries().find(|(known, _)| *known == name) {
                return Some(entry);
            }
            name = self.says.get("renames")?.get(name)?.as_str()?;
        }
        None
    }

    /// Where the plugin of an entry comes from.
    pub(super) fn source_of(&self, entry: &Value) -> Result<Source, String> {
        let root = self.says.pointer("/metadata/pluginRoot");
        let source = entry.get("source").unwrap_or(&Value::Null);
        source::of_plugin(source, root.and_then(Value::as_str))
    }
}

/// What Claude Code has written down of its marketplaces.
fn claude_codes(at: &Places) -> Value {
    let file = at.config.join("plugins/known_marketplaces.json");
    json_file(&file).ok().flatten().unwrap_or_default()
}

/// Where each marketplace comes from that is known here: on cdeck's own list, in the settings, or to
/// Claude Code.
pub(super) fn known(at: &Places, settings: &Settings) -> Result<BTreeMap<String, Source>, String> {
    let place = |(name, says): (&String, &Value)| {
        let source = source::of_market(says.get("source")?);
        Some((name.clone(), source.ok()?))
    };
    let theirs = claude_codes(at);
    let theirs = theirs.as_object().into_iter().flatten();
    let mut all: BTreeMap<String, Source> = theirs.filter_map(place).collect();
    let set = settings.table("/extraKnownMarketplaces");
    all.extend(set.iter().filter_map(|(name, says)| place((name, says))));
    let own = list::read(&at.home)?.markets.into_iter();
    all.extend(own.map(|(name, market)| (name, market.source)));
    Ok(all)
}

/// Those whose lists are here already.
pub(super) fn here(at: &Places) -> Result<Vec<Shop>, String> {
    let own = list::read(&at.home)?.markets.into_values();
    let theirs = claude_codes(at);
    let theirs = theirs.as_object().into_iter().flatten();
    let place = |says: &Value| Some(PathBuf::from(says.get("installLocation")?.as_str()?));
    let theirs = theirs.filter_map(|(_, says)| place(says));
    let mut all: Vec<Shop> = Vec::new();
    for folder in own.map(|market| market.at).chain(theirs) {
        let shop = Shop::read(folder).ok().flatten();
        let is_new = |shop: &Shop| all.iter().all(|known| known.name != shop.name);
        all.extend(shop.filter(is_new));
    }
    Ok(all)
}

/// What the marketplace of one of Claude Code's plugins says of it.
pub(super) fn entry_of_claude_codes(at: &Places, id: &str) -> Option<Value> {
    let (name, market) = id.split_once('@')?;
    let known = claude_codes(at);
    let folder = known.get(market)?.get("installLocation")?.as_str()?;
    let shop = Shop::read(folder.into()).ok().flatten()?;
    shop.entry(name).cloned()
}

/// Take over the marketplace that was fetched to `folder`, and write it down; `None` when there is none.
/// Blocking.
pub(super) fn taken_over(
    source: &Source,
    folder: PathBuf,
    at: &Places,
) -> Result<Option<Shop>, String> {
    let Some(shop) = Shop::read(folder.clone())? else {
        return Ok(None);
    };
    let place = if matches!(source, Source::Folder { .. }) {
        folder
    } else {
        let place = list::market(&at.home, &shop.name);
        let part = place.with_extension(format!("part-{}", std::process::id()));
        let put = copied(&folder, &folder, &part).and_then(|version| {
            let whole = Whole {
                dir: &place,
                version: &version,
                keeps: None,
            };
            whole.put(|new| {
                let take = || {
                    std::fs::remove_dir(new)?;
                    std::fs::rename(&part, new)
                };
                take().map_err(|error| format!("{}: {error}", new.display()))
            })
        });
        let _ = std::fs::remove_dir_all(&part);
        put?;
        place
    };
    let market = Market {
        source: source.clone(),
        at: place.clone(),
        got_ms: now_ms(),
    };
    let name = shop.name.clone();
    list::change(&at.home, |list| list.markets.insert(name, market))?;
    Shop::read(place)
}

/// The marketplace at `source` as it is now.
pub(super) async fn renewed(source: &Source, at: &Places, vars: &Vars) -> Result<Shop, String> {
    if let Source::Inline { says } = source {
        let shop = Shop::of(says.clone(), at.home.clone());
        return shop.ok_or_else(|| "The settings name a marketplace without a name.".to_owned());
    }
    Policy::here(at).await?.lets(source)?;
    let beside = list::folder(&at.home);
    let shop = in_scratch(&beside, async |into: PathBuf| {
        let folder = fetched(source, &into, vars).await?;
        let (source, at) = (source.clone(), at.clone());
        pool::blocking(move || taken_over(&source, folder, &at)).await
    });
    let none = || format!("{} is no marketplace: it has no {CATALOG}.", source.words());
    shop.await?.ok_or_else(none)
}
