//! How an account is paid for.

/// How an account is paid for, which decides how ranking spends it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Billing {
    /// A subscription whose windows reset: unspent room is waste, so it is ranked by
    /// deadlines. `weight` is the plan's size relative to a Pro plan.
    Subscription { weight: f64 },
    /// Pay per token, under a daily budget the owner must declare. Never ahead of
    /// subscription room.
    Metered { daily_budget_usd: f64 },
    /// A monthly credit (a Google AI plan's Gemini API credit) that rolls over for
    /// `rollover_months`: spent soonest-expiring first.
    Credits {
        monthly_usd: f64,
        rollover_months: u32,
    },
    /// A free tier, counted against declared limits. Takes no repository content.
    Free,
    /// A machine of the owner's own.
    Unmetered,
}

impl Billing {
    /// A quota that is paid for whether it is used or not: what is left at its reset is money lost.
    /// Tokens that are paid as they are used wait for as long as it takes.
    #[must_use]
    pub const fn expires(self) -> bool {
        matches!(self, Self::Subscription { .. } | Self::Credits { .. })
    }

    /// How it is paid, in the word the pages and the router's status read.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Subscription { .. } => "plan",
            Self::Credits { .. } => "credits",
            Self::Metered { .. } => "tokens",
            Self::Free => "free",
            Self::Unmetered => "own",
        }
    }
}
