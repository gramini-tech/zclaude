//! Which model a request goes to, how hard it thinks, and how much it is told.

use super::{Loop, TIER};
use crate::model::effort::Effort;
use crate::native::drive::Wish;
use crate::native::guide::Guide;

/// How hard a strong model thinks where nobody says. To think less hard while it writes what it has
/// decided saved nothing: most of the thought comes before that.
const STRONG: Effort = Effort::High;

impl Loop {
    /// Which model is asked for, and how hard it is to think: as the session is set, else as the
    /// person's settings have it. A child thinks as its lead or its kind of work says.
    pub(super) fn wish(&self) -> Wish {
        let own = || (self.lead().is_none() && self.guide().is_light()).then_some(STRONG);
        let unsaid = || self.boot.settings.effort().or_else(own);
        // A skill may name a model for the turn that it is used in.
        let lent = &self.cx.lent;
        let effort = lent.effort().map(|effort| effort.to_string());
        let effort = effort.or_else(|| self.chosen.effort.clone());
        Wish {
            tier: (lent.tier()).map_or_else(|| self.tier().to_owned(), |tier| tier.to_string()),
            effort: effort.or_else(|| unsaid().map(|effort| effort.to_string())),
        }
    }

    /// The tier that the session is set to.
    pub(super) fn tier(&self) -> &str {
        self.chosen.tier.as_deref().unwrap_or(TIER)
    }

    /// How much is told of how to go about the work.
    pub(super) fn guide(&self) -> Guide {
        Guide::of(self.tier())
    }
}
