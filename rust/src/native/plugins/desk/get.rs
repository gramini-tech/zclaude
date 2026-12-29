//! Fetching a plugin or the list of a marketplace.

use std::path::PathBuf;

use serde_json::Value;

use super::super::fetch::{Vars, fetched, in_scratch};
use super::super::policy::Policy;
use super::super::shop::{self, Shop};
use super::super::source::Source;
use super::super::{Plugin, list};
use super::Desk;
use super::take::{New, taken};
use crate::model::pool;
use crate::native::shell_env;

impl New {
    /// What the marketplace `shop` says of its plugin `name`, that is known here as `id`.
    pub(super) fn of(name: &str, id: Option<&str>, shop: &Shop) -> Result<Self, String> {
        let entry = shop
            .entry(name)
            .ok_or_else(|| format!("{} has no plugin {name}.", shop.name))?;
        let name = entry.get("name").and_then(Value::as_str).unwrap_or(name);
        let whole = || format!("{name}@{}", shop.name);
        Ok(Self {
            id: id.map_or_else(whole, str::to_owned),
            source: shop.source_of(entry)?,
            entry: Some(entry.clone()),
        })
    }
}

impl Desk {
    pub(super) async fn vars(&self) -> Vars {
        shell_env::whole(&self.env).await
    }

    /// Fetch a plugin and have it here; `from` is its marketplace's folder.
    pub(super) async fn get(
        &self,
        new: New,
        from: Option<PathBuf>,
        vars: &Vars,
    ) -> Result<Plugin, String> {
        let home = self.at.home.clone();
        if let (Source::Within { path }, Some(root)) = (&new.source, from) {
            let folder = root.join(path);
            let take = move || taken(&home, &new, folder, &root);
            return pool::blocking(take).await;
        }
        Policy::here(&self.at).await?.lets(&new.source)?;
        in_scratch(&list::folder(&self.at.home), |into: PathBuf| async move {
            let folder = fetched(&new.source, &into, vars).await?;
            let take = move || taken(&home, &new, folder, &into);
            pool::blocking(take).await
        })
        .await
    }

    /// The marketplace `name` as it is now.
    pub(super) async fn market(&self, name: &str, vars: &Vars) -> Result<Shop, String> {
        let desk = self.clone();
        let known = move || shop::known(&desk.at, &desk.settings()?);
        let known = pool::blocking(known).await?;
        let source = known.get(name).ok_or_else(|| {
            format!(
                "There is no marketplace {name} here. `add <owner/repo or address>` brings one."
            )
        })?;
        shop::renewed(source, &self.at, vars).await
    }
}
