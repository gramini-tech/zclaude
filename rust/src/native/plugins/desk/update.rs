//! Bringing what is here up to date.

use std::collections::BTreeMap;

use super::super::fetch::Vars;
use super::super::list::{self, Kept};
use super::super::shop::Shop;
use super::super::source::Source;
use super::Desk;
use super::take::New;
use crate::model::pool;

impl Desk {
    /// Fetch again what cdeck fetched: the plugin or the marketplace `name`, or everything.
    pub(super) async fn update(&self, name: Option<&str>) -> Result<String, String> {
        let home = self.at.home.clone();
        let list = pool::blocking(move || list::read(&home)).await?;
        let vars = self.vars().await;
        if let Some(name) = name.filter(|name| list.markets.contains_key(*name)) {
            return self.renew_market(name, &vars).await;
        }
        let only = self.whole(name).await?;
        let is_wanted = |id: &String| only.as_ref().is_none_or(|only| only == id);
        let mut all = list.plugins.iter();
        let mut lines = Vec::new();
        let mut shops = BTreeMap::new();
        while let Some((id, kept)) = all.find(|(id, kept)| kept.at.is_some() && is_wanted(id)) {
            let said = self.renew(id, kept, &mut shops, &vars).await;
            lines.push(said.unwrap_or_else(|why| format!("{id} stays as it is: {why}")));
        }
        if lines.is_empty() {
            return Err("cdeck fetched none of them. Claude Code updates its own: `claude plugin update <name>`.".to_owned());
        }
        Ok(lines.join("\n"))
    }

    /// Fetch one plugin again.
    async fn renew(
        &self,
        id: &str,
        kept: &Kept,
        shops: &mut BTreeMap<String, Shop>,
        vars: &Vars,
    ) -> Result<String, String> {
        let source = kept.source.clone();
        if let Some(Source::Folder { path }) = &source {
            return Ok(format!("{id} is used where it is, in {}.", path.display()));
        }
        let (new, from) = if let Some((name, market)) = id.split_once('@') {
            let shop = self.shop(market, shops, vars).await?;
            (New::of(name, Some(id), &shop)?, Some(shop.at))
        } else {
            let source = source.ok_or("nobody knows where it is from.")?;
            let new = New {
                id: id.to_owned(),
                source,
                entry: None,
            };
            (new, None)
        };
        let plugin = self.get(new, from, vars).await?;
        Ok(if Some(&plugin.at) == kept.at.as_ref() {
            format!("{id} is up to date.")
        } else {
            format!("{id} is renewed. Sessions have it from their next request on.")
        })
    }

    /// The marketplace `name` as it is now, fetched once for all its plugins.
    async fn shop(
        &self,
        name: &str,
        shops: &mut BTreeMap<String, Shop>,
        vars: &Vars,
    ) -> Result<Shop, String> {
        if let Some(shop) = shops.get(name) {
            return Ok(shop.clone());
        }
        let shop = self.market(name, vars).await?;
        shops.insert(name.to_owned(), shop.clone());
        Ok(shop)
    }

    async fn renew_market(&self, name: &str, vars: &Vars) -> Result<String, String> {
        let count = self.market(name, vars).await?.entries().count();
        Ok(format!(
            "The list of {name} is up to date, with {count} plugins. The plugins that you have are as they were: `update` alone renews them."
        ))
    }

    /// The whole name of the plugin that is meant.
    async fn whole(&self, name: Option<&str>) -> Result<Option<String>, String> {
        let Some(name) = name.map(str::to_owned) else {
            return Ok(None);
        };
        let desk = self.clone();
        let named = pool::blocking(move || desk.named(&name)).await?;
        Ok(Some(named.plugin.id))
    }
}
