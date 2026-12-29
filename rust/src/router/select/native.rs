//! Who answers a request of our own harness.

use super::{Ask, Picker, Resolved};
use crate::model::roles::{Mode, Role};
use crate::model::tiers::Tier;
use crate::providers::ProviderId;

/// Whose models a target serves; `None` for the session's own login and another harness.
const fn provider_of(target: &Resolved) -> Option<ProviderId> {
    match target {
        Resolved::Account { provider, .. } => Some(*provider),
        Resolved::Session { .. } | Resolved::Harness { .. } => None,
    }
}

impl Picker<'_> {
    /// The role that places a request of our own harness: that of a session which another one has
    /// started, in load-balancing mode, once roles are given out. T1 work has its own rule.
    pub(super) fn placed_by(&self, ask: &Ask<'_>) -> Option<Role> {
        let roles = &self.snapshot.roles;
        ask.role
            .filter(|_| roles.in_use() && roles.mode() == Mode::Balance && ask.tier != Tier::T1)
    }

    /// Whether `role`'s work goes to this target before any other. An account that is paid by the
    /// token is spent only where the session was started on it.
    pub(super) fn is_for_role(&self, target: &Resolved, role: Role) -> bool {
        let holds = |name: &str| self.snapshot.roles.holds(name, role);
        target.owner().is_some_and(holds) && !self.paid_by_the_token(target)
    }

    /// Who may answer our own harness: whoever holds the role that places the request, then the
    /// profile the session was started on, then whoever served this conversation last, then the
    /// rest. Once roles are given out, a profile that runs no sessions takes its role's work only.
    /// A plan's login that only its maker's own program may use is not among them.
    pub(super) fn for_native(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        prefer: Option<&str>,
    ) -> Vec<Resolved> {
        let mut out = self.helpers(ask, excluded);
        out.extend(self.model_targets(ask, excluded, |_, _| true));
        let role = self.placed_by(ask);
        let is_placed = |target: &Resolved| role.is_some_and(|r| self.is_for_role(target, r));
        let is_chosen = |target: &Resolved| {
            ask.session_profile.is_some() && target.owner() == ask.session_profile
        };
        if self.snapshot.roles.in_use() {
            out.retain(|t| is_chosen(t) || is_placed(t) || self.main_ok(t, ask));
        }
        out.sort_by_key(|target| {
            let is_kept = prefer == Some(target.key());
            (!is_placed(target), !is_chosen(target), !is_kept)
        });
        // The person chose this provider's models: only another account of it stands in.
        let may_follow = |held: &Resolved, other: &Resolved| {
            (!is_chosen(held) || provider_of(other) == provider_of(held))
                && is_placed(other) == is_placed(held)
        };
        if let Some(at) = self.most_urgent(ask, &out, may_follow) {
            let target = out.remove(at);
            out.insert(0, target);
        }
        out
    }
}
