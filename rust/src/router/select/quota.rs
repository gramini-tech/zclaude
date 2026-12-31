//! When a conversation leaves the account that holds its cache. A plan is paid for whether it is used or
//! not, so what is left of it at its reset is money lost, while storing a conversation again is paid once. No
//! session stays on an account that can wait while another one's quota is wasted. Tokens that are paid as they
//! are used run out for nobody: they draw no session, and one that is on them goes back to a plan with room.

use super::{Ask, MOVE_MARGIN, Picker, Resolved};
use crate::model::tiers::Tier;

impl Picker<'_> {
    /// When the quota of an account must start being spent, for one whose quota runs out.
    pub(super) fn due(&self, tier: Tier, name: &str) -> Option<u64> {
        self.snapshot.deadlines.get(&tier)?.get(name).copied()
    }

    /// Whether a conversation on account `from` must move to `to`, the tier's first: `to`'s
    /// room lapses sooner by the margin (an account with nothing running always yields to one
    /// whose room is lapsing).
    #[allow(clippy::cast_precision_loss)] // ms spans far below 2^52
    pub(super) fn urgent_elsewhere(&self, tier: Tier, from: &str, to: &str) -> bool {
        if from == to {
            return false;
        }
        let slack = |name: &str| {
            let due = self.due(tier, name);
            due.map(|at| at.saturating_sub(self.now_ms) as f64)
        };
        match (slack(to), slack(from)) {
            (Some(_), None) => true,
            (Some(to), Some(from)) => to * MOVE_MARGIN < from,
            (None, _) => false,
        }
    }

    /// Whether `other` is to be used instead of `held`.
    pub(super) fn is_drawn(&self, ask: &Ask<'_>, held: &Resolved, other: &Resolved) -> bool {
        let accounts = Self::account_of(held, ask).zip(Self::account_of(other, ask));
        accounts.is_some_and(|(from, to)| {
            self.urgent_elsewhere(ask.tier, from, to)
                || (self.paid_by_the_token(held) && !self.paid_by_the_token(other))
        })
    }

    /// Where in `order` the target stands whose quota runs out first, of those that draw the request
    /// from the first one and `may_follow` it.
    pub(super) fn most_urgent(
        &self,
        ask: &Ask<'_>,
        order: &[Resolved],
        may_follow: impl Fn(&Resolved, &Resolved) -> bool,
    ) -> Option<usize> {
        let held = order.first()?;
        let due = |target: &Resolved| {
            let name = Self::account_of(target, ask)?;
            self.due(ask.tier, name)
        };
        let drawing = order
            .iter()
            .enumerate()
            .filter(|(_, other)| may_follow(held, other) && self.is_drawn(ask, held, other));
        drawing
            .min_by_key(|(_, other)| due(other).unwrap_or(u64::MAX))
            .map(|(at, _)| at)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::model::route_table::RouteTable;
    use crate::providers::{Billing, ProviderId};
    use crate::router::select::{Account, ModelAccount, Penalties, Snapshot};

    const NOW: u64 = 10_000_000_000;
    const HOUR: u64 = 3_600_000;
    const PLAN: Billing = Billing::Subscription { weight: 1.0 };
    const TOKENS: Billing = Billing::Metered {
        daily_budget_usd: 5.0,
    };

    /// Accounts in the ranking's order: name, provider, how it is paid, and in how many hours its
    /// quota must start being spent.
    type Row = (&'static str, &'static str, Billing, Option<u64>);

    fn snapshot(rows: &[Row]) -> Snapshot {
        let provider = |id: &str| ProviderId::parse(id).unwrap();
        let names = || rows.iter().map(|(name, ..)| (*name).to_owned());
        Snapshot {
            accounts: rows
                .iter()
                .map(|(name, id, ..)| Account {
                    name: (*name).to_owned(),
                    provider: provider(id),
                    eligible: vec![Tier::T2],
                })
                .collect(),
            ranked: HashMap::from([(Tier::T2, names().collect())]),
            models: rows
                .iter()
                .filter(|(_, id, ..)| *id != "anthropic")
                .map(|(name, id, billing, _)| ModelAccount {
                    name: (*name).to_owned(),
                    provider: provider(id),
                    identity: (*name).to_owned(),
                    billing: *billing,
                    models: vec![("m".to_owned(), Some(Tier::T2))],
                })
                .collect(),
            deadlines: HashMap::from([(
                Tier::T2,
                rows.iter()
                    .filter_map(|(name, .., due)| Some(((*name).to_owned(), NOW + (*due)? * HOUR)))
                    .collect(),
            )]),
            ..Snapshot::default()
        }
    }

    /// Who answers our own harness next, for a session started on `chosen` whose cache `held` has.
    fn next(rows: &[Row], chosen: Option<&str>, held: &str) -> String {
        let snapshot = snapshot(rows);
        let mut penalties = Penalties::default();
        let mut picker = Picker {
            table: &RouteTable::default(),
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms: NOW,
        };
        let ask = Ask {
            tier: Tier::T2,
            session_profile: chosen,
            native: true,
            wanted: None,
            needs_tools: true,
            prompt_tokens: 1_000,
            max_tokens: 1_000,
            role: None,
            body: None,
        };
        let key = |name: &str| {
            let account = snapshot.models.iter().find(|a| a.name == name);
            account.map(ModelAccount::key)
        };
        let prefer = key(held);
        if let Some(plan) = picker.plan_for_native(&ask, false, prefer.as_deref(), &[]) {
            return plan;
        }
        let order = picker.choose(&ask, &[], prefer.as_deref());
        order.first().unwrap().owner().unwrap().to_owned()
    }

    #[test]
    fn no_session_stays_on_an_account_that_can_wait_while_a_quota_is_wasted() {
        let rows = |soon| {
            [
                ("soon", "xai", PLAN, Some(soon)),
                ("later", "openai", PLAN, Some(9)),
            ]
        };
        assert_eq!(next(&rows(5), None, "later"), "soon");
        assert_eq!(
            next(&rows(7), None, "later"),
            "later",
            "seven hours against nine waste nothing: the cache stays"
        );
        let plan = [
            ("claude", "anthropic", PLAN, Some(5)),
            ("later", "openai", PLAN, Some(9)),
        ];
        assert_eq!(next(&plan, None, "later"), "claude", "by its program");
    }

    #[test]
    fn a_session_keeps_to_the_provider_whose_models_were_chosen() {
        let rows = [
            ("other", "xai", PLAN, Some(1)),
            ("second", "openai", PLAN, Some(3)),
            ("first", "openai", PLAN, Some(9)),
        ];
        assert_eq!(next(&rows, Some("first"), "first"), "second");
        assert_eq!(next(&rows[..1], Some("other"), "other"), "other");
        let alone = [rows[0], rows[2]];
        assert_eq!(next(&alone, Some("first"), "first"), "first");
    }

    #[test]
    fn tokens_that_are_paid_as_they_are_used_draw_nobody_and_yield_to_any_plan() {
        let idle = [("plan", "xai", PLAN, None), ("key", "openai", TOKENS, None)];
        assert_eq!(next(&idle, None, "plan"), "plan");
        assert_eq!(next(&idle, None, "key"), "plan", "a plan has room again");
        assert_eq!(
            next(&idle, Some("key"), "key"),
            "key",
            "the person chose its models"
        );
        let two = [
            ("one", "xai", TOKENS, None),
            ("two", "openai", TOKENS, None),
        ];
        assert_eq!(next(&two, None, "two"), "two", "its cache is there");
    }
}
