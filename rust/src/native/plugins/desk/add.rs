//! Having a plugin come here.

use std::path::{Path, PathBuf};

use super::super::fetch::{Vars, fetched, in_scratch};
use super::super::policy::Policy;
use super::super::shop::{self, Shop};
use super::super::source::{self, Source};
use super::super::{Plugin, all, list, name_in};
use super::take::{New, own_name, taken};
use super::{Desk, told};
use crate::model::pool;

/// As many plugins of a marketplace are named when it is added.
const NAMED: usize = 12;

/// What came of a source that a person named.
enum Came {
    Market(Shop),
    Plugin(String),
}

impl Desk {
    pub(super) async fn add(&self, what: &str) -> Result<String, String> {
        let vars = self.vars().await;
        if let Some(source) = source::typed(what, &self.at.cwd)? {
            return match self.look_at(source, &vars).await? {
                Came::Market(shop) => self.add_market(&shop, &vars).await,
                Came::Plugin(said) => Ok(said),
            };
        }
        let (name, market) = match what.split_once('@') {
            Some((name, market)) => (name, market.to_owned()),
            None => (what, self.market_with(what).await?),
        };
        let shop = self.market(&market, &vars).await?;
        self.add_from(name, &shop, &vars).await
    }

    /// The marketplace whose list names the plugin `name`.
    async fn market_with(&self, name: &str) -> Result<String, String> {
        let at = self.at.clone();
        let here = pool::blocking(move || shop::here(&at)).await?;
        let mut has_it = here.into_iter().filter(|shop| shop.entry(name).is_some());
        match (has_it.next(), has_it.next()) {
            (Some(only), None) => Ok(only.name),
            (Some(one), Some(other)) => Err(format!(
                "Say which: {name}@{} or {name}@{}.",
                one.name, other.name
            )),
            _ => Err(format!(
                "No marketplace that is here has {name}. `find <words>` looks in them; `add <owner/repo>` brings another."
            )),
        }
    }

    /// Fetch what a person named, and see whether it is a marketplace or a plugin.
    async fn look_at(&self, source: Source, vars: &Vars) -> Result<Came, String> {
        Policy::here(&self.at).await?.lets(&source)?;
        let desk = self.clone();
        in_scratch(&list::folder(&self.at.home), |into: PathBuf| async move {
            let folder = fetched(&source, &into, vars).await?;
            pool::blocking(move || desk.came(source, folder, &into)).await
        })
        .await
    }

    /// Take what was fetched into `folder` for the marketplace or the plugin that it is.
    fn came(&self, source: Source, folder: PathBuf, into: &Path) -> Result<Came, String> {
        if let Some(shop) = shop::taken_over(&source, folder.clone(), &self.at)? {
            return Ok(Came::Market(shop));
        }
        let id = own_name(&folder, &source);
        let new = New {
            id: id.clone(),
            source,
            entry: None,
        };
        let plugin = taken(&self.at.home, &new, folder, into)?;
        Ok(Came::Plugin(
            told::new(&plugin, self.named(&id)?.is_on) + &self.lacks(&plugin),
        ))
    }

    /// A marketplace came: with a single plugin that is what was meant.
    async fn add_market(&self, shop: &Shop, vars: &Vars) -> Result<String, String> {
        let names: Vec<&str> = shop.entries().map(|(name, _)| name).collect();
        if let [only] = names.as_slice() {
            return self.add_from(only, shop, vars).await;
        }
        let first: Vec<&str> = names.iter().take(NAMED).copied().collect();
        let more = names.len().saturating_sub(NAMED);
        let more =
            (more > 0).then(|| format!(" and {more} more, which `find <words>` looks through"));
        Ok(format!(
            "The marketplace {} is here. It has {}{}. `add <name>@{}` brings one of them.",
            shop.name,
            first.join(", "),
            more.unwrap_or_default(),
            shop.name
        ))
    }

    /// Have a plugin of the marketplace `shop` here, and those that it needs.
    async fn add_from(&self, name: &str, shop: &Shop, vars: &Vars) -> Result<String, String> {
        let mut said = Vec::new();
        let mut wanted = vec![name.to_owned()];
        while let Some(name) = wanted.pop() {
            let end = format!("@{}", shop.name);
            let plain = name.trim_end_matches(&end);
            if plain.contains('@') {
                said.push(format!("It needs {plain} too: `add {plain}`."));
                continue;
            }
            let new = New::of(plain, None, shop)?;
            let id = new.id.clone();
            let plugin = self.get(new, Some(shop.at.clone()), vars).await?;
            let desk = self.clone();
            let stands = pool::blocking(move || desk.named(&id)).await?;
            said.push(told::new(&plugin, stands.is_on) + &self.lacks(&plugin));
            wanted.extend(self.not_here(&plugin, &shop.name).await?);
        }
        Ok(said.join("\n\n"))
    }

    /// What a plugin needs and is not here.
    async fn not_here(&self, plugin: &Plugin, market: &str) -> Result<Vec<String>, String> {
        let (desk, needs, market) = (self.clone(), plugin.needs(), market.to_owned());
        pool::blocking(move || {
            let here = all(&desk.at, &desk.settings()?);
            let is_here = |need: &String| {
                let whole = format!("{}@{market}", name_in(need));
                let is_it = |id: &String| id == need || (!need.contains('@') && *id == whole);
                here.iter().any(|one| is_it(&one.plugin.id))
            };
            Ok(needs.into_iter().filter(|need| !is_here(need)).collect())
        })
        .await
    }
}
