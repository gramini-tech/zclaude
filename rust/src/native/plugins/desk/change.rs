//! What a person changes about a plugin that is here.

use super::super::Plugin;
use super::super::list::{self, Kept};
use super::super::setting::Setting;
use super::{Desk, told};

/// The setting `key` of a plugin, or what it has instead.
fn setting<'a>(plugin: &'a Plugin, key: &str) -> Result<&'a Setting, String> {
    let known = plugin.settings();
    known.get(key).ok_or_else(|| {
        let names: Vec<&str> = known.keys().map(String::as_str).collect();
        match names.as_slice() {
            [] => format!("{} has nothing to set.", plugin.id),
            names => format!("{} has {} to set.", plugin.id, names.join(", ")),
        }
    })
}

impl Desk {
    /// Change what is known of the plugin `name`; its whole name.
    pub(super) fn change(
        &self,
        name: &str,
        work: impl FnOnce(&mut Kept),
    ) -> Result<String, String> {
        let id = self.named(name)?.plugin.id;
        list::change(&self.at.home, |list| {
            work(list.plugins.entry(id.clone()).or_default());
        })?;
        Ok(id)
    }

    pub(super) fn switch(&self, name: &str, is_on: bool) -> Result<String, String> {
        let id = self.change(name, |kept| kept.on = Some(is_on))?;
        let stands = self.named(&id)?;
        if stands.is_on != is_on {
            return Err(format!(
                "Whoever looks after this machine has the last word on {id}."
            ));
        }
        let how = if is_on { "on" } else { "off" };
        let wants = is_on.then(|| told::wants(&stands.plugin) + &self.lacks(&stands.plugin));
        Ok(format!(
            "{id} is {how} for Native in every folder.{}",
            wants.unwrap_or_default()
        ))
    }

    pub(super) fn set(&self, name: &str, key: &str, value: String) -> Result<String, String> {
        let plugin = self.named(name)?.plugin;
        let setting = setting(&plugin, key)?;
        if setting.is_secret && self.is_logged {
            return Err(format!(
                "{key} is a secret, and what you type here stays in the session's log. Set it in a terminal of this machine: `cdeck setup plugin set {} {key}`.",
                plugin.id
            ));
        }
        setting.takes.takes(&value)?;
        self.change(&plugin.id, |kept| {
            kept.options.insert(key.to_owned(), value.into());
        })?;
        Ok(format!("{key} of {} is set.", plugin.id))
    }

    pub(super) fn remove(&self, name: &str) -> Result<String, String> {
        let list = list::read(&self.at.home)?;
        if list.markets.contains_key(name) {
            return self.remove_market(name, &list);
        }
        let stands = self.named(name)?;
        let id = &stands.plugin.id;
        if !stands.is_ours {
            return Err(format!(
                "Claude Code installed {id}, and its files stay its own. `disable {id}` switches it off in Native."
            ));
        }
        list::change(&self.at.home, |list| list.plugins.remove(id))?;
        let home = &self.at.home;
        for gone in [list::versions(home, id), list::data(home, id)] {
            // On Windows what still runs stays, and goes with the next one of this name.
            let _ = std::fs::remove_dir_all(gone);
        }
        Ok(format!("Removed {id} and what it had kept."))
    }

    pub(super) fn remove_market(&self, name: &str, list: &list::List) -> Result<String, String> {
        let end = format!("@{name}");
        let from_it = list.plugins.iter();
        let from_it = from_it.filter(|(id, kept)| kept.at.is_some() && id.ends_with(&end));
        let from_it: Vec<&str> = from_it.map(|(id, _)| id.as_str()).collect();
        if !from_it.is_empty() {
            return Err(format!(
                "{} came from it. Remove them first.",
                from_it.join(", ")
            ));
        }
        list::change(&self.at.home, |list| list.markets.remove(name))?;
        let _ = std::fs::remove_dir_all(list::market(&self.at.home, name));
        Ok(format!("Removed the marketplace {name}."))
    }
}
