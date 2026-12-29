//! What there is to see of plugins and marketplaces.

use serde_json::Value;

use super::super::shop::{Shop, here, known};
use super::super::{Plugin, Stands, all, missing, name_in};
use super::{Desk, told};
use crate::native::boot::settings::Settings;

/// How many a search shows.
const FOUND: usize = 20;

/// The plugins of a marketplace that have all the words, by their whole names, each with what it is for.
fn with_words(shop: &Shop, words: &[String]) -> Vec<(String, String)> {
    let one = |(name, entry): (&str, &Value)| {
        let about = entry.get("description").and_then(Value::as_str);
        let about = about.unwrap_or_default();
        let text = format!("{name} {about}").to_lowercase();
        let has_all = words.iter().all(|word| text.contains(word));
        has_all.then(|| (format!("{name}@{}", shop.name), about.to_owned()))
    };
    shop.entries().filter_map(one).collect()
}

impl Desk {
    pub(super) fn settings(&self) -> Result<Settings, String> {
        Settings::read(&self.at).map_err(|fault| fault.to_string())
    }

    pub(super) fn list(&self) -> Result<String, String> {
        let settings = self.settings()?;
        let markets = known(&self.at, &settings)?;
        Ok(told::list(
            &all(&self.at, &settings),
            &missing(&self.at, &settings),
            &markets,
        ))
    }

    /// The plugin that is meant by `name`: its whole name, or as much as tells it from others.
    pub(super) fn named(&self, name: &str) -> Result<Stands, String> {
        let all = all(&self.at, &self.settings()?).into_iter();
        let is_it = |plugin: &Plugin| {
            plugin.id == name || name_in(&plugin.id) == name || plugin.name == name
        };
        let mut found: Vec<Stands> = all.filter(|one| is_it(&one.plugin)).collect();
        if let Some(whole) = found.iter().position(|one| one.plugin.id == name) {
            return Ok(found.swap_remove(whole));
        }
        match (found.pop(), found.first()) {
            (Some(only), None) => Ok(only),
            (Some(last), Some(_)) => {
                let ids = found.iter().chain([&last]).map(|one| one.plugin.id.clone());
                let ids: Vec<String> = ids.collect();
                Err(format!("Say which: {}.", ids.join(" or ")))
            }
            _ => Err(format!("There is no plugin {name} here.")),
        }
    }

    pub(super) fn find(&self, words: &[String]) -> Result<String, String> {
        let shops = here(&self.at)?;
        if shops.is_empty() {
            return Err("No list of a marketplace is here yet. `add <owner/repo>` brings one, such as anthropics/claude-plugins-official.".to_owned());
        }
        let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
        let found = shops.iter().flat_map(|shop| with_words(shop, &words));
        Ok(told::found(&found.collect::<Vec<_>>(), FOUND))
    }

    /// Whether the setting `key` of the plugin `name` is a secret.
    ///
    /// # Errors
    ///
    /// There is no such plugin.
    pub fn is_secret(&self, name: &str, key: &str) -> Result<bool, String> {
        let plugin = self.named(name)?.plugin;
        Ok(plugin.settings().get(key).is_some_and(|one| one.is_secret))
    }
}
