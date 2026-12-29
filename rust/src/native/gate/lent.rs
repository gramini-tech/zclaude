//! What a skill brings along for as long as the turn goes on that it was opened in: tools that need no
//! leave, tools that are not to be used, a model and how hard it thinks. And what a role, or the hooks
//! of a skill, ask for as long as the session lasts.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::act::Act;
use super::rules::{Rules, Says};
use crate::model::effort::Effort;
use crate::model::tiers::Tier;
use crate::native::boot::Places;
use crate::native::boot::form::Form;

#[derive(Default)]
struct Held {
    rules: Rules,
    tier: Option<Tier>,
    effort: Option<Effort>,
}

#[derive(Default)]
pub struct Lent(Mutex<Held>);

impl Lent {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Of two skills in one turn the later one's model counts, and the rules of both.
    pub fn add(&self, form: &Form, places: &Places) {
        let mut held = self.held();
        held.rules.add(form, places);
        held.tier = form.tier.or(held.tier);
        held.effort = form.effort.or(held.effort);
    }

    /// The turn is over.
    pub fn end(&self) {
        *self.held() = Held::default();
    }

    #[must_use]
    pub fn tier(&self) -> Option<Tier> {
        self.held().tier
    }

    #[must_use]
    pub fn effort(&self) -> Option<Effort> {
        self.held().effort
    }

    #[must_use]
    pub fn say(&self, act: &Act) -> Says {
        self.held().rules.say(act)
    }
}

/// What a role or an opened skill asks for as long as the session lasts.
#[derive(Clone)]
pub struct Kept {
    pub form: Arc<Form>,
    /// The folder that its files are in.
    pub root: PathBuf,
    /// Where a role keeps its notes, which it writes itself.
    pub notes: Option<PathBuf>,
    /// The session has this role, and with it no other tools.
    pub is_role: bool,
}

/// All of those of a session.
#[derive(Default)]
pub struct AllKept(Mutex<Vec<Kept>>);

impl AllKept {
    #[must_use]
    pub const fn new(kept: Vec<Kept>) -> Self {
        Self(Mutex::new(kept))
    }

    pub fn all(&self) -> MutexGuard<'_, Vec<Kept>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the session's role asks for.
    #[must_use]
    pub fn role(&self) -> Option<Arc<Form>> {
        let role = self.all().iter().find(|kept| kept.is_role).cloned()?;
        Some(role.form)
    }

    /// Keep this too; whether it is new.
    pub fn add(&self, kept: Kept) -> bool {
        let mut all = self.all();
        let is_new = all.iter().all(|known| known.form != kept.form);
        all.extend(is_new.then_some(kept));
        is_new
    }
}
