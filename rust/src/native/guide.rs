//! How much a model is told of how to go about its work. A strong one goes about it well by itself: told
//! how, it only thinks longer. What holds for every model stands in the common text.

use crate::model::tiers::Tier;

/// The weakest tier that finds its way with the common text alone.
const BY_ITSELF: Tier = Tier::T2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guide {
    /// What it cannot know: the tools, the project and the user's rules.
    Light,
    /// How to go about the work too.
    Full,
}

impl Guide {
    /// For a model of `tier`, by its word.
    #[must_use]
    pub fn of(tier: &str) -> Self {
        let is_strong = Tier::parse(tier).is_some_and(|tier| tier.serves(BY_ITSELF));
        if is_strong { Self::Light } else { Self::Full }
    }

    #[must_use]
    pub fn is_light(self) -> bool {
        self == Self::Light
    }

    /// What a session is told first.
    #[must_use]
    pub const fn system(self) -> &'static str {
        match self {
            Self::Light => include_str!("../../assets/prompt/system.md"),
            Self::Full => super::SYSTEM,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strong_model_is_told_less_and_all_of_that_is_told_to_the_others_too() {
        assert_eq!(["T1", "T2"].map(Guide::of), [Guide::Light; 2]);
        assert_eq!(["T3", "T4", "T5", "x"].map(Guide::of), [Guide::Full; 4]);
        let (light, full) = (Guide::Light.system(), Guide::Full.system());
        assert!(full.starts_with(light) && full.len() > light.len());
    }
}
