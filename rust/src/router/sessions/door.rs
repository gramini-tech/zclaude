//! Who may start now. A machine has memory for so many teams at work; one more waits its turn,
//! and what it was told is in its log by then, so that neither a restart nor a closed window loses
//! it. A child belongs to a team that is at work already, so it never waits: its parent would.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::{Line, Sessions, locked};
use crate::harness::Place;
use crate::link::facts::{Facts, Memory};
use crate::session::event::TurnEnd;
use crate::session::ids::SessionId;
use crate::session::journal::Journal;
use crate::session::log;
use crate::session::options;
use crate::session::order::{Order, Refused, What};

/// What one team at work is reckoned to take, with the builds and servers it starts.
const TEAM: u64 = 4 << 30;
/// Processors one team at work is reckoned to keep busy.
const CORES: f64 = 2.0;
/// How long a start counts as one that says nothing of itself.
const START: Duration = Duration::from_secs(5);

/// Who waits, by the folder of the machine's sessions, the next one first. There is an entry as
/// long as a thread minds it.
static QUEUES: LazyLock<Mutex<HashMap<PathBuf, VecDeque<SessionId>>>> =
    LazyLock::new(Mutex::default);

/// How many are to start before the session in `dir`, if it waits for its turn.
#[must_use]
pub(super) fn before(dir: &Path) -> Option<usize> {
    let queues = locked(&QUEUES);
    let name = dir.file_name()?.to_str()?;
    let queue = queues.get(dir.parent()?)?;
    queue.iter().position(|id| id.as_str() == name)
}

/// What the machine does already.
#[derive(Debug, Default)]
struct Busy {
    /// The teams at work, by the session a person talks to.
    teams: HashSet<SessionId>,
    starting: usize,
}

impl Busy {
    fn leaves_place(&self, memory: Option<Memory>) -> bool {
        has_place(self.teams.len(), self.starting, at_once(), memory)
    }
}

/// Whether a worker that runs was started just now and has not said what it does.
fn is_silent(began: Began, state: &str) -> bool {
    state.is_empty() && began.is_some_and(|at| at.elapsed() < START)
}

/// How many teams at work the memory is enough for.
fn most(memory: Memory) -> u64 {
    (memory.total / TEAM).max(1)
}

/// What stays free for everything else on the machine.
const fn kept_free(memory: Memory) -> u64 {
    memory.total / 10
}

/// Teams that start at the same time: each reads its project and runs its hooks just then.
fn at_once() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    (cores / 2).max(2)
}

/// Whether one more team may start. The only one always may: waiting would not make room.
fn has_place(at_work: usize, starting: usize, at_once: usize, memory: Option<Memory>) -> bool {
    if at_work == 0 {
        return true;
    }
    starting < at_once
        && memory.is_none_or(|memory| {
            (at_work as u64) < most(memory) && memory.free >= kept_free(memory)
        })
}

/// How many more teams the machine has room for, by its memory and its load. `None`: it can tell
/// neither.
#[must_use]
pub fn room(at_work: usize, waiting: usize, facts: &Facts) -> Option<u64> {
    let taken = (at_work + waiting) as u64;
    let by_memory = facts.memory.map(|memory| {
        let free = memory.free.saturating_sub(kept_free(memory)) / TEAM;
        most(memory).saturating_sub(taken).min(free)
    });
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )] // a handful of processors, never below 0
    let by_load = facts
        .load
        .zip(facts.cores)
        .map(|(load, cores)| ((cores as f64 - load) / CORES).max(0.0) as u64);
    match (by_memory, by_load) {
        (Some(memory), Some(load)) => Some(memory.min(load)),
        (one, other) => one.or(other),
    }
}

/// Whether another process has the session open, a window for one. A process that is just being
/// started where its last writer was looks the same for an instant, and nobody would start it then.
fn is_held(dir: &Path) -> bool {
    (0..5).all(|_| {
        let is_live = log::is_live(dir);
        if is_live {
            std::thread::sleep(Duration::from_millis(8));
        }
        is_live
    })
}

impl Sessions {
    /// Start a worker if none is there and the machine has a place for it; else it waits.
    pub(super) fn ensure_worker(self: &Arc<Self>, id: &SessionId, line: &Arc<Line>) {
        let Ok(dir) = log::dir_of(&self.home, id) else {
            return;
        };
        if locked(&line.starts).running || is_held(&dir) {
            return;
        }
        // Asked before the door is held: it may take a moment.
        let memory = (self.memory)();
        let mut queues = locked(&QUEUES);
        let mut starts = locked(&line.starts);
        if starts.running || is_held(&dir) {
            return;
        }
        let root = self.root_of(id);
        let all = self.home.sessions();
        let is_next = queues
            .get(&all)
            .and_then(VecDeque::front)
            .is_none_or(|next| next == id);
        let busy = self.busy_but(id);
        let may = root.as_ref().is_some_and(|root| busy.teams.contains(root))
            || (is_next && busy.leaves_place(memory));
        if may {
            if let Some(queue) = queues.get_mut(&all) {
                queue.retain(|one| one != id);
            }
            drop(queues);
            self.start(id, line, &mut starts, &dir);
            return;
        }
        drop(starts);
        let is_new = !queues.contains_key(&all);
        let queue = queues.entry(all).or_default();
        let waits = queue.contains(id);
        if !waits {
            queue.push_back(id.clone());
        }
        drop(queues);
        self.write_down(id, line);
        if !waits {
            tracing::info!(session = %id, "waits for a place");
            (self.changed)(json!({ "kind": "session", "id": id }));
        }
        if is_new {
            tokio::spawn(Arc::clone(self).stay_at_the_door());
        }
    }

    fn root_of(&self, id: &SessionId) -> Option<SessionId> {
        self.opened(id).ok().map(|opened| opened.root)
    }

    /// What is at work besides `id`.
    fn busy_but(&self, id: &SessionId) -> Busy {
        let lines: Vec<(SessionId, Arc<Line>)> = locked(&self.live)
            .iter()
            .filter(|(one, _)| *one != id)
            .map(|(one, line)| (one.clone(), Arc::clone(line)))
            .collect();
        let mut busy = Busy::default();
        for (one, line) in lines {
            let starts = locked(&line.starts);
            let (running, began) = (starts.running, starts.began);
            drop(starts);
            let state = locked(&line.told).0.clone();
            let is_starting = running && is_silent(began, &state);
            // One that has said nothing since its start is about to.
            let is_working = match state.as_str() {
                "working" => true,
                "" => running,
                _ => false,
            };
            let is_there =
                || running || log::dir_of(&self.home, &one).is_ok_and(|dir| log::is_live(&dir));
            if !(is_starting || (is_working && is_there())) {
                continue;
            }
            busy.starting += usize::from(is_starting);
            busy.teams.extend(self.root_of(&one));
        }
        busy
    }

    /// The teams at work, and those that wait to be.
    #[must_use]
    pub fn at_work(&self) -> (usize, usize) {
        let waiting = locked(&QUEUES)
            .get(&self.home.sessions())
            .map_or(0, VecDeque::len);
        (self.busy_but(&SessionId::from("")).teams.len(), waiting)
    }

    /// Put what waits for a worker into the log, where the worker finds it whenever it starts.
    /// What only a harness can do goes on waiting.
    pub(super) fn write_down(&self, id: &SessionId, line: &Line) {
        if locked(&line.queue).is_empty() {
            return;
        }
        // Somebody has it open: they take the orders.
        let Ok(journal) = Journal::resume(&self.home, id) else {
            return;
        };
        let mut left = VecDeque::new();
        let waiting = std::mem::take(&mut *locked(&line.queue));
        for one in waiting {
            let since = journal.now().seq;
            match take(&journal, &one.order) {
                Some(taken) => {
                    let _ = one.taken.send(taken.and(Ok(since)));
                }
                None => left.push_back(one),
            }
        }
        let mut queue = locked(&line.queue);
        left.append(&mut queue);
        *queue = left;
        drop(queue);
        drop(journal);
        line.grew.send_modify(|_| {});
        (self.changed)(json!({ "kind": "session", "id": id }));
    }

    /// Let in whoever is next, if there is a place, and say whether that is out of the way. `None`:
    /// nobody waits.
    pub(super) fn mind_the_door(self: &Arc<Self>) -> Option<bool> {
        let all = self.home.sessions();
        let next = {
            let mut queues = locked(&QUEUES);
            let Some(next) = queues.get(&all).and_then(VecDeque::front).cloned() else {
                queues.remove(&all);
                return None;
            };
            next
        };
        let line = self.line(&next);
        if locked(&line.queue).is_empty() && !self.has_work(&next) {
            // It was stopped, ended or removed meanwhile.
            if let Some(queue) = locked(&QUEUES).get_mut(&all) {
                queue.retain(|one| *one != next);
            }
            (self.changed)(json!({ "kind": "session", "id": next }));
        } else {
            self.ensure_worker(&next, &line);
        }
        let queues = locked(&QUEUES);
        Some(queues.get(&all).and_then(VecDeque::front) != Some(&next))
    }
}

/// What becomes of `order` where no harness runs. `None`: one has to.
fn take(journal: &Journal, order: &Order) -> Option<Result<(), Refused>> {
    let taken = match &order.what {
        What::Say { .. } | What::Note { .. } | What::Answer { .. } | What::End => {
            journal.take(order)
        }
        What::Set { values } => {
            let harness = crate::harness::find(&journal.opened().harness);
            let offered = harness.map(|h| h.options(Place::Headless));
            match options::check(&offered.unwrap_or_default(), values) {
                Ok(()) => journal.take(order),
                Err(why) => return Some(Err(Refused::Invalid(why))),
            }
        }
        What::Stop => {
            let ended = journal.end(None, TurnEnd::Stopped);
            return Some(
                ended
                    .map(|_| ())
                    .map_err(|error| Refused::Invalid(error.to_string())),
            );
        }
        _ => return None,
    };
    Some(taken.map(|_| ()))
}

/// When a worker was started last.
pub(super) type Began = Option<Instant>;

#[cfg(test)]
#[path = "door_tests.rs"]
mod tests;
