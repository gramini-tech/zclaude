//! Whether this machine leads. It says so in a row of its own, and works the answer out anew
//! whenever a line or a row changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::Links;
use super::own::{IS, LEADS, LINES};
use crate::fleet::leader::{self, Reached};

/// Looked at this often without a change: a leader that is silent makes none.
const LOOK: Duration = Duration::from_secs(5);

/// Who was followed last, and since when no leader is reached.
#[derive(Default)]
struct Followed {
    whom: Option<String>,
    missed: Option<Instant>,
}

fn is_so(row: Option<Value>, what: &str) -> bool {
    row.is_some_and(|row| row.get(what) == Some(&Value::Bool(true)))
}

impl Links {
    /// The machine that leads, as far as this one knows. Itself while it knows of no other.
    #[must_use]
    pub fn leader(&self) -> Option<String> {
        self.leads.borrow().clone()
    }

    /// Before the daemon ends: another machine takes over at once, and need not find out by the
    /// silence.
    pub async fn goodbye(&self) {
        self.state().is_ending = true;
        if self.leader() == self.me() && !self.up().is_empty() {
            // Its lines are still up, and it may be the best of all: nobody is to wait for it.
            self.news.say(LEADS, Some(&json!({ "goes": true })));
            tokio::time::sleep(self.pace.gap()).await;
        }
    }

    pub(super) async fn choose(self: Arc<Self>) {
        let (mut rows, mut lines) = (self.news.changes(), self.moved.subscribe());
        let mut followed = Followed {
            whom: None,
            missed: Some(Instant::now()),
        };
        loop {
            rows.mark_unchanged();
            lines.mark_unchanged();
            self.follow_or_lead(&mut followed);
            tokio::select! {
                _ = rows.changed() => {}
                _ = lines.changed() => {}
                () = tokio::time::sleep(LOOK.min(self.pace.silent())) => {}
            }
        }
    }

    fn follow_or_lead(&self, followed: &mut Followed) {
        let Some(me) = self.me().filter(|_| !self.state().is_ending) else {
            return;
        };
        let reached = self.reached(&me);
        let is_led = reached.iter().any(|one| one.term.is_some());
        if is_led {
            followed.missed = None;
        } else if followed.missed.is_none() && !self.said_goodbye(followed.whom.as_deref()) {
            followed.missed = Some(Instant::now());
        }
        let missed = followed.missed.map(|at| {
            // A test does not wait half a minute.
            let usual = Duration::from_secs(leader::SILENT_S).as_secs_f64();
            at.elapsed()
                .mul_f64(usual / self.pace.silent().as_secs_f64())
        });
        let whom = leader::leader(&reached, missed).map(ToOwned::to_owned);
        if let Some(whom) = &whom {
            self.say_that(*whom == me);
            followed.whom = Some(whom.clone());
        }
        self.leads.send_if_modified(|leads| {
            let is_new = *leads != whom;
            *leads = whom;
            is_new
        });
    }

    /// Say in a row whether this machine leads.
    fn say_that(&self, it_leads: bool) {
        let me = self.me().unwrap_or_default();
        let term = self.term_of(&me).unwrap_or_else(|| self.last_term() + 1);
        let row = it_leads.then_some(json!({ "term": term }));
        self.news.say(LEADS, row.as_ref());
    }

    /// Whether `whom` took back that it leads, instead of falling silent.
    fn said_goodbye(&self, whom: Option<&str>) -> bool {
        whom.is_some_and(|whom| self.news.one(whom, LEADS).is_none() || self.goes(whom))
    }

    /// Whether `machine` is about to end or to leave.
    fn goes(&self, machine: &str) -> bool {
        is_so(self.news.one(machine, LEADS), "goes")
    }

    fn last_term(&self) -> u64 {
        let known = self.known().into_iter();
        let terms = known.filter_map(|(machine, _)| self.term_of(&machine));
        // The store remembers it when every daemon was started anew.
        let of_store = self.kept().map(|kept| kept.held.head.term);
        terms.chain(of_store).max().unwrap_or_default()
    }

    pub(super) fn term_of(&self, machine: &str) -> Option<u64> {
        self.news.one(machine, LEADS)?.get("term")?.as_u64()
    }

    /// This machine and all that it reaches, also by way of another one.
    fn reached(&self, me: &str) -> Vec<Reached> {
        let known: BTreeMap<String, i64> = self.known().into_iter().collect();
        let mut reached = BTreeSet::from([me.to_owned()]);
        let mut next: Vec<String> = self.up();
        while let Some(machine) = next.pop() {
            if known.contains_key(&machine) && reached.insert(machine.clone()) {
                let lines = self.news.one(&machine, LINES).unwrap_or_default();
                let lines = lines.as_array().into_iter().flatten();
                next.extend(lines.filter_map(Value::as_str).map(ToOwned::to_owned));
            }
        }
        let one = |id: String| Reached {
            is_always_on: is_so(self.news.one(&id, IS), "always_on"),
            joined_ms: known.get(&id).copied().unwrap_or_default(),
            term: self.term_of(&id),
            id,
        };
        // What this one said when it left its last fleet does not count in the new one.
        let stays = reached.into_iter().filter(|id| id == me || !self.goes(id));
        stays.map(one).collect()
    }
}
