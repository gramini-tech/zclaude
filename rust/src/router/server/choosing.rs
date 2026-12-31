//! Who takes a request, asked again after each refusal.

use super::{HOLD_PAST_MS, Routing};
use crate::model::tiers::Tier;
use crate::providers::{Burst, ProviderId};
use crate::router::attempt::Selector;
use crate::router::classify::Request as Classified;
use crate::router::select::{Ask, Picker, Resolved};

/// The selector for one request: the whole table when admitted, the session's
/// own login only when not (Node's passthroughOnly), and always for a command check.
pub(super) struct Choosing<'a> {
    pub(super) routing: &'a std::sync::Mutex<Routing>,
    pub(super) rerank: &'a tokio::sync::Notify,
    pub(super) own_login_only: bool,
    /// The conversation, and where its cache was (looked up once, before the first pick, as Node does).
    pub(super) conversation: String,
    pub(super) prefer: Option<String>,
    pub(super) request: &'a Classified,
}

/// The owner's own servers after everyone else: how fast one answers is not known, and a plan
/// takes a small question in seconds. One that the session was started on keeps its place.
fn own_servers_last(targets: &mut [Resolved], ask: &Ask<'_>) {
    targets.sort_by_key(|target| {
        let is_server = matches!(
            target,
            Resolved::Account {
                provider: ProviderId::Local,
                ..
            }
        );
        is_server && target.owner() != ask.session_profile
    });
}

impl Choosing<'_> {
    /// Somebody waits for this answer and goes on without it.
    pub(super) fn waits(&self) -> bool {
        self.request.why.as_deref() == Some(crate::native::opinion::claims::WHY)
    }

    /// Our own harness's command check: a Claude plan with room judges it before any helper does.
    fn is_judged(&self) -> bool {
        self.request.why.as_deref() == Some(crate::native::gate::check::WHY)
    }

    /// Where somebody waits for the answer, a throttled account is not paced: another can give it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // the table's bounds are small and positive
    pub(super) fn burst(&self) -> Burst {
        let routing = self.routing.lock();
        let table = &routing
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .table;
        let most = table.burst_max_attempts as u64;
        Burst {
            max_attempts: if self.waits() { 0 } else { most },
            max_wait_ms: table.burst_max_wait_ms,
            quota_threshold_ms: table.burst_quota_threshold_ms,
        }
    }

    /// The first moment from now to `until_ms` at which this request may have a target: a sit-out
    /// ending that gives it one, or the ranking's next event (a window's reset). A sit-out that
    /// ends without helping this request is no reason to wait.
    pub(super) fn back_at(&self, ask: &Ask<'_>, now_ms: u64, until_ms: u64) -> Option<u64> {
        let routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ends: Vec<u64> = routing
            .penalties
            .sitting_out(now_ms)
            .into_iter()
            .map(|(_, _, until, _)| until)
            .filter(|at| at + HOLD_PAST_MS <= until_ms)
            .collect();
        ends.sort_unstable();
        let freed = ends.into_iter().find(|at| {
            let mut penalties = routing.penalties.clone();
            let mut picker = Picker {
                table: &routing.table,
                snapshot: &routing.snapshot,
                penalties: &mut penalties,
                now_ms: *at,
            };
            !picker.choose(ask, &[], None).is_empty()
        });
        let event = routing
            .snapshot
            .next_event_ms
            .filter(|at| *at > now_ms && at + HOLD_PAST_MS <= until_ms);
        freed.into_iter().chain(event).min()
    }

    /// See [`Picker::plan_for_native`]; `is_left`: whoever else there is has refused.
    pub(super) fn plan_for_native(&self, ask: &Ask<'_>, is_left: bool) -> Option<String> {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A session that was started on the owner's own server keeps its words there.
        let mut own = routing.snapshot.local.iter().map(|own| own.name.as_str());
        let is_at_home = own.any(|own| ask.session_profile == Some(own));
        let is_left = is_left || (self.is_judged() && !is_at_home);
        let Routing {
            table,
            snapshot,
            penalties,
            ..
        } = &mut *routing;
        let mut picker = Picker {
            table,
            snapshot,
            penalties,
            now_ms: crate::model::time::now_ms().unsigned_abs(),
        };
        ask.native
            .then(|| {
                picker.plan_for_native(ask, is_left, self.prefer.as_deref(), &self.request.without)
            })
            .flatten()
    }
}

impl Selector for Choosing<'_> {
    fn choose(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.own_login_only {
            let session = Resolved::Session {
                name: "session".into(),
            };
            return if excluded.iter().any(|e| e == "session") {
                Vec::new()
            } else {
                vec![session]
            };
        }
        let Routing {
            table,
            snapshot,
            penalties,
            ..
        } = &mut *routing;
        let mut picker = Picker {
            table,
            snapshot,
            penalties,
            now_ms: crate::model::time::now_ms().unsigned_abs(),
        };
        let mut targets = picker.choose(ask, excluded, self.prefer.as_deref());
        if self.waits() {
            own_servers_last(&mut targets, ask);
        }
        targets
    }

    fn penalise(&mut self, key: &str, for_ms: Option<u64>, why: &str, tiers: &[Tier]) {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = crate::model::time::now_ms().unsigned_abs();
        if tiers.is_empty() {
            routing
                .penalties
                .penalise(key, for_ms, why, now, None, None);
        }
        for tier in tiers {
            routing
                .penalties
                .penalise(key, for_ms, why, now, Some(*tier), None);
        }
        routing.affinity.release(&self.conversation);
        drop(routing);
        self.rerank.notify_one();
    }
}
