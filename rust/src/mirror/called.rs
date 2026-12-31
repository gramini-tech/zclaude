//! The accounts by who they are: one that has another name now is still the same one.

use std::collections::BTreeMap;

use serde_json::Value;

use super::Round;
use super::decide::names;
use crate::accounts::{change, record, support};
use crate::fleet::entries::Kind;
use crate::fleet::who::account_of;

impl Round<'_> {
    /// An account that has another name in the store since the last time gets that name here, where
    /// removing it and making it anew would lose its folder.
    pub(super) fn call_them_as_there(&mut self) -> Result<(), String> {
        let mut registry = support::registry(self.ctx.home);
        let who = |name: &str, record: &Value| {
            account_of(record, None).or_else(|| self.known.who.get(name).cloned())
        };
        let here = registry.profiles.iter();
        let here = here.filter(|one| !self.known.leaving.contains(&one.name));
        let here: BTreeMap<_, _> = here
            .map(|one| (one.name.clone(), who(&one.name, &record::portable(one))))
            .collect();
        let is_news = |name: &String| {
            let key = Kind::Profile.of(name.as_str());
            let agreed = self.known.agreed.get(&key).map(|agreed| &agreed.there);
            agreed != self.there(&key).as_ref()
        };
        let mut there = self.theirs.accounts();
        there.retain(|name, _| is_news(name));
        let names = names(&here, &there);
        if names.is_empty() {
            return Ok(());
        }
        let called = change::call_them(self.ctx.home, &mut registry, &names);
        called.map_err(|why| why.to_string())?;
        self.known.call_them(&names);
        Ok(())
    }

    /// Who the accounts here are, by what the store has under their names now.
    pub(super) fn remember_who(&mut self) {
        let registry = support::registry(self.ctx.home);
        let is_here = |name: &String| registry.get(name).is_some();
        let mut all = self.theirs.accounts();
        all.retain(|name, _| is_here(name));
        // One that came and has another name since is still one that came.
        let is_called = |name: String| {
            let who = self.known.who.get(&name);
            let now = all
                .iter()
                .find(|(_, is)| is.is_some() && is.as_ref() == who);
            let now = now.map(|(now, _)| now.clone());
            if is_here(&name) { Some(name) } else { now }
        };
        let came = std::mem::take(&mut self.known.came).into_iter();
        self.known.came = came.filter_map(is_called).collect();
        self.known.who.retain(|name, _| is_here(name));
        self.known
            .who
            .extend(all.into_iter().filter_map(|(name, who)| Some((name, who?))));
    }
}
