//! What each of the devices is told, and whether it arrives there.

use std::collections::BTreeSet;

use super::{Device, Devices, held};
use crate::phone::notices::Notice;
use crate::phone::push::Address;
use crate::phone::turns::{Turn, Wish};

/// Where one device is told.
#[derive(Debug, Clone)]
pub struct Told {
    pub name: String,
    pub at: Address,
}

/// Whom to tell what, and how long until something more may be told.
pub type Turns = std::io::Result<(Vec<(Told, Vec<Notice>)>, Option<i64>)>;

/// The turn of one device that is told something, and whether that changes what it was told.
fn turn_of(
    one: &Device,
    turn: impl Fn(&Wish, Option<&BTreeSet<String>>) -> Turn,
) -> Option<(Told, Turn, bool)> {
    let to = Told {
        name: one.name.clone(),
        at: one.push.clone()?,
    };
    let turn = turn(&one.wish, one.told.as_ref());
    let is_other = one.told.as_ref() != Some(&turn.told);
    Some((to, turn, is_other))
}

impl Devices {
    /// Tell `name` at `push` from now on, or no more.
    pub fn tell(&self, name: &str, push: Option<Address>, wish: Wish) -> std::io::Result<bool> {
        let is_there = self.on(name, |one| {
            if one.push.is_none() {
                one.told = None;
            }
            one.push = push;
            one.wish = wish;
            one.fault = None;
        })?;
        self.changed.notify_one();
        Ok(is_there)
    }

    /// How the last notice to `name` went: `Err` says why it did not arrive.
    pub fn arrived(&self, name: &str, went: Result<(), String>) {
        let was = held(&self.kept)
            .devices
            .iter()
            .find(|one| one.name == name)
            .and_then(|one| one.fault.clone());
        let is = went.err();
        if was != is
            && let Err(error) = self.on(name, |one| one.fault = is)
        {
            tracing::warn!(%error, "how a notice went could not be written");
        }
    }

    /// Who is to be told.
    #[must_use]
    pub fn told_at(&self) -> Vec<Told> {
        held(&self.kept)
            .devices
            .iter()
            .filter_map(|one| {
                Some(Told {
                    name: one.name.clone(),
                    at: one.push.clone()?,
                })
            })
            .collect()
    }

    /// Whether notices reach `name` at `at`.
    #[must_use]
    pub fn is_reached(&self, name: &str, at: &Address) -> bool {
        let kept = held(&self.kept);
        let mut devices = kept.devices.iter();
        devices.any(|one| one.name == name && one.push.as_ref() == Some(at) && one.fault.is_none())
    }

    /// Tell `name` nothing more.
    pub fn tell_no_more(&self, name: &str) -> std::io::Result<bool> {
        self.tell(name, None, Wish::default())
    }

    /// Give each device its turn: whom to tell what, and how long until something that waits may be
    /// told. It is written down first: a daemon that ends in between is silent once, and never nags.
    pub fn turns(&self, turn: impl Fn(&Wish, Option<&BTreeSet<String>>) -> Turn) -> Turns {
        let devices = held(&self.kept).devices.clone();
        let turns = devices.iter().filter_map(|one| turn_of(one, &turn));
        let turns: Vec<(Told, Turn, bool)> = turns.collect();
        if turns.iter().any(|(.., is_other)| *is_other) {
            self.keep_told(&turns)?;
        }
        let next_ms = turns.iter().filter_map(|(_, turn, _)| turn.next_ms).min();
        let new = turns.into_iter().map(|(to, turn, _)| (to, turn.new));
        Ok((new.collect(), next_ms))
    }

    fn keep_told(&self, turns: &[(Told, Turn, bool)]) -> std::io::Result<()> {
        self.change(|kept| {
            for (to, turn, _) in turns {
                let mut devices = kept.devices.iter_mut();
                if let Some(one) = devices.find(|one| one.name == to.name) {
                    one.told = Some(turn.told.clone());
                }
            }
        })
    }
}
