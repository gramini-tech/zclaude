//! Which model a request goes to, how hard it thinks, and how much it is told. Two things are kept
//! apart: to decide what is built and to judge it, and to write it. The first is where a wrong
//! thought costs the outcome.

use super::{Loop, TIER};
use crate::model::effort::Effort;
use crate::model::tiers::Tier;
use crate::native::drive::Wish;
use crate::native::guide::Guide;

/// How hard a strong model thinks about what is built and whether it is right, where nobody says.
const DECIDES: Effort = Effort::High;
/// How hard it thinks while it writes that, where nobody says.
const WRITES: Effort = Effort::Medium;

/// How strong a wish is: the tier, and at one tier the effort.
fn strength(wish: &Wish) -> (Option<std::cmp::Reverse<Tier>>, Effort) {
    let effort = wish.effort.as_deref().and_then(Effort::parse);
    let tier = Tier::parse(&wish.tier).map(std::cmp::Reverse);
    (tier, effort.unwrap_or_default())
}

impl Loop {
    /// Which model is asked for, and how hard it is to think.
    pub(super) fn wish(&self) -> Wish {
        let writer = self.writer().filter(|_| self.hand.is_with_the_writer());
        writer.unwrap_or_else(|| self.decider())
    }

    /// Who decides and judges: as the session is set, else as the person's settings have it.
    fn decider(&self) -> Wish {
        let of_settings = || self.boot.settings.effort();
        let own = || (self.lead().is_none() && self.guide().is_light()).then_some(DECIDES);
        let unsaid = || of_settings().or_else(own).map(|effort| effort.to_string());
        Wish {
            tier: self.tier().to_owned(),
            effort: self.chosen.effort.clone().or_else(unsaid),
        }
    }

    /// Who writes, where that takes less than to decide. What a child does is parted from the
    /// deciding already, and a weaker model has to think all the way.
    pub(super) fn writer(&self) -> Option<Wish> {
        let first = self.decider();
        let own = self.chosen.writer.as_deref().and_then(Tier::parse);
        let is_other = own.is_some_and(|own| own.as_str() != first.tier);
        let effort = self.chosen.writer_effort.clone();
        if self.lead().is_some() || !(self.guide().is_light() || is_other || effort.is_some()) {
            return None;
        }
        let unsaid = || {
            if is_other {
                first.effort.clone()
            } else {
                Some(WRITES.to_string())
            }
        };
        let writer = Wish {
            tier: own.map_or_else(|| first.tier.clone(), |own| own.to_string()),
            effort: effort.or_else(unsaid),
        };
        (strength(&writer) < strength(&first)).then_some(writer)
    }

    /// The tier that the session is set to.
    pub(super) fn tier(&self) -> &str {
        self.chosen.tier.as_deref().unwrap_or(TIER)
    }

    /// How much is told of how to go about the work. Whoever writes reads what the first one did.
    pub(super) fn guide(&self) -> Guide {
        Guide::of(self.tier())
    }
}
