//! Which plan's own program answers a request of our own harness.

use std::ops::ControlFlow;

use super::{Ask, Picker, Resolved};
use crate::model::roles::Role;

impl Picker<'_> {
    /// The plan that serves a request of our own harness through its maker's program: the best of
    /// those that hold the role which places it, the one the session was started on, or, where
    /// nobody else can take the request without being paid by the token for it, the best one. A
    /// session that nobody placed leaves its account for a plan whose quota would be wasted.
    /// `without`: plans whose program does not answer where the request comes from.
    pub fn plan_for_native(
        &mut self,
        ask: &Ask<'_>,
        is_left: bool,
        prefer: Option<&str>,
        without: &[String],
    ) -> Option<String> {
        if let ControlFlow::Break(placed) = self.plan_for_role(ask, is_left, prefer, without) {
            return placed;
        }
        let plans = self.ranked(ask, without, None);
        let direct = self.for_native(ask, &[], prefer);
        let mut names = plans.iter().filter_map(Resolved::owner);
        let chosen = names
            .clone()
            .find(|name| ask.session_profile == Some(*name));
        let waiting = direct.first().zip(plans.first());
        let is_drawn = ask.session_profile.is_none()
            && waiting.is_some_and(|(held, plan)| self.is_drawn(ask, held, plan));
        let is_served = direct
            .iter()
            .any(|target| target.owner() == ask.session_profile || !self.paid_by_the_token(target));
        let is_open = is_left || is_drawn || !is_served;
        let name = chosen.or_else(|| names.next().filter(|_| is_open));
        name.map(str::to_owned)
    }

    /// The same where a role places the request; to continue leaves it to the plans of the main agent.
    fn plan_for_role(
        &mut self,
        ask: &Ask<'_>,
        is_left: bool,
        prefer: Option<&str>,
        without: &[String],
    ) -> ControlFlow<Option<String>> {
        let Some(role) = self.placed_by(ask) else {
            return ControlFlow::Continue(());
        };
        let holders: Vec<Resolved> = self
            .for_native(ask, &[], None)
            .into_iter()
            .filter(|target| self.is_for_role(target, role))
            .collect();
        let Some(plan) = self.plan_of_role(role, ask, without) else {
            let is_served = !holders.is_empty() && !is_left;
            return if is_served {
                ControlFlow::Break(None)
            } else {
                ControlFlow::Continue(())
            };
        };
        // As for a subagent of Claude Code: room that is running comes first, and a plan with
        // nothing running after the accounts that lose nothing by being used. A conversation
        // stays where its cache is while that wastes no quota.
        let is_kept = holders
            .iter()
            .find(|target| prefer == Some(target.key()))
            .and_then(Resolved::owner)
            .is_some_and(|held| !self.urgent_elsewhere(ask.tier, held, &plan));
        let lapses = self.due(ask.tier, &plan).is_some();
        let is_taken = is_left || holders.is_empty() || (lapses && !is_kept);
        ControlFlow::Break(is_taken.then_some(plan))
    }

    /// The best plan with room for the request that holds `role`.
    fn plan_of_role(&mut self, role: Role, ask: &Ask<'_>, without: &[String]) -> Option<String> {
        let names = self.snapshot.ranked_anthropic(ask.tier);
        names.into_iter().find(|name| {
            self.snapshot.roles.holds(name, role)
                && !without.contains(name)
                && !self.penalties.penalised(name, self.now_ms, Some(ask.tier))
        })
    }
}
