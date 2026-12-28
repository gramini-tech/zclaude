//! Which model a request goes to, and how much it is told.

use super::{Loop, TIER};
use crate::native::drive::Wish;
use crate::native::guide::Guide;

impl Loop {
    /// Which model is asked for, and how hard it is to think: as the session is set, else as the
    /// person's settings have it.
    pub(super) fn wish(&self) -> Wish {
        let settings = &self.boot.settings;
        let finisher = self.hand.tier();
        let own = finisher.and(self.chosen.finish_effort.clone());
        Wish {
            tier: finisher.unwrap_or_else(|| self.tier()).to_owned(),
            effort: own
                .or_else(|| self.chosen.effort.clone())
                .or_else(|| settings.effort().as_ref().map(ToString::to_string)),
        }
    }

    /// The tier that the session is set to.
    pub(super) fn tier(&self) -> &str {
        self.chosen.tier.as_deref().unwrap_or(TIER)
    }

    /// How much is told of how to go about the work. Whoever finishes reads what the first one did.
    pub(super) fn guide(&self) -> Guide {
        Guide::of(self.tier())
    }
}
