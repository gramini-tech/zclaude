//! Everything a session can reach through `more`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::search::{Known, names};
use super::slot::Slot;
use super::way::Way;
use super::{Cx, Done, locked};
use crate::native::boot::Boot;
use crate::native::boot::roles::Role;
use crate::native::boot::skills::Skill;
use crate::native::mcp::{Card, Server, kit};
use crate::native::prompt::begun;
use crate::native::speaker;
use crate::session::block::Block;

/// What is there now, and is read anew while a session runs.
#[derive(Default)]
pub struct Held<T>(RwLock<Arc<T>>);

impl<T> Held<T> {
    fn new(now: T) -> Self {
        Self(RwLock::new(Arc::new(now)))
    }

    pub fn get(&self) -> Arc<T> {
        Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn set(&self, now: T) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(now);
    }
}

/// The skills, the roles and the servers.
#[derive(Default)]
pub struct Shelf {
    /// Servers used for the first time, whose own words are to be passed on.
    pub met: Mutex<BTreeSet<String>>,
    pub skills: Held<Vec<Skill>>,
    /// What a child can be.
    pub roles: Held<Vec<Role>>,
    pub servers: Held<Vec<Arc<Slot>>>,
    /// How to start one; none for a shelf that stays empty.
    way: Option<Arc<Way>>,
}

/// The skill that `asked` begins with, and what follows its name.
fn named<'a>(asked: &'a str, skills: &'a [Skill]) -> Option<(&'a Skill, Option<&'a str>)> {
    let is = |name: &str| skills.iter().find(|skill| skill.name == name);
    let whole = is(asked).map(|skill| (skill, None));
    whole.or_else(|| {
        let (name, given) = asked.split_once(char::is_whitespace)?;
        Some((is(name)?, Some(given.trim())))
    })
}

impl Shelf {
    /// One that was never seen starts at once, beside everything else. Called within the runtime.
    #[must_use]
    pub fn new(servers: Vec<Server>, skills: Vec<Skill>, way: Way) -> Self {
        let shelf = Self {
            skills: Held::new(skills),
            way: Some(Arc::new(way)),
            ..Self::default()
        };
        shelf.set_servers(servers);
        shelf
    }

    /// The shelf that a session starts with.
    #[must_use]
    pub fn of(boot: &Boot, way: Way) -> Self {
        let shelf = Self::new(boot.servers.clone(), boot.skills.clone(), way);
        shelf.roles.set(boot.roles.clone());
        shelf
    }

    /// Have these from now on. One that stays as it was goes on running.
    pub fn set_servers(&self, servers: Vec<Server>) {
        let Some(way) = &self.way else {
            return;
        };
        let had = self.servers.get();
        let slots = servers.into_iter().map(|server| {
            let same = |s: &&Arc<Slot>| s.server.name == server.name && s.server == server;
            if let Some(slot) = had.iter().find(same) {
                return Arc::clone(slot);
            }
            Slot::new(server, Arc::clone(way))
        });
        let slots = slots.collect();
        self.servers.set(slots);
    }

    /// How each server stands, in words that change only when something did.
    #[must_use]
    pub fn stands(&self) -> BTreeMap<String, String> {
        self.servers
            .get()
            .iter()
            .map(|slot| (slot.server.name.clone(), slot.stands()))
            .collect()
    }

    /// What servers that were just used for the first time say about how to use them.
    pub fn met(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *locked(&self.met))
            .into_iter()
            .filter_map(|name| {
                let words = locked(&self.slot(&name)?.card)
                    .as_ref()?
                    .instructions
                    .clone();
                (!words.trim().is_empty()).then_some((name, words))
            })
            .collect()
    }

    #[must_use]
    pub fn slot(&self, name: &str) -> Option<Arc<Slot>> {
        self.servers
            .get()
            .iter()
            .find(|s| s.server.name == name)
            .cloned()
    }

    /// Open a skill; what follows its name is given to it.
    pub async fn open(&self, asked: &str, cx: &Cx) -> Done {
        let skills = self.skills.get();
        let asked = asked.trim().trim_start_matches('/');
        let Some((skill, given)) = named(asked, &skills) else {
            return Done::failed(format!(
                "There is no skill {asked:?}. There is: {}.",
                names(skills.iter().filter(|s| s.offered).map(|s| &*s.name))
            ));
        };
        match begun(skill, given, cx).await {
            Ok(text) => Done::ok(vec![Block::text(text)]),
            Err(why) => Done::failed(why),
        }
    }

    /// What servers offer, of those that have said it.
    pub fn cards(&self) -> BTreeMap<String, Card> {
        self.servers
            .get()
            .iter()
            .filter_map(|s| Some((s.server.name.clone(), locked(&s.card).clone()?)))
            .collect()
    }

    /// What fits `words`, best first; without any, everything by name.
    pub fn find(&self, words: &str) -> String {
        self.servers.get().iter().for_each(Slot::look_again);
        let mut cards = self.cards();
        let mut unknown = self.stands();
        unknown.retain(|name, _| !cards.contains_key(name));
        if self.way.is_some() && self.slot(speaker::FLEET).is_none() {
            cards.insert(speaker::FLEET.to_owned(), speaker::card());
        }
        let skills = self.skills.get();
        let known = Known {
            skills: skills.iter().filter(|s| s.offered).collect(),
            cards,
            unknown,
            addable: kit::known()
                .iter()
                .filter(|(name, _)| self.slot(name).is_none())
                .map(|(name, known)| (name.as_str(), known.about.as_str()))
                .collect(),
            instead: kit::instead(),
        };
        known.find(words)
    }
}
