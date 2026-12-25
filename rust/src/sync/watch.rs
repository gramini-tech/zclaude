//! Keeping a machine in step without anybody running `cdeck sync now`
//! (src/sync/watch.js).
//!
//! The watch is a job of its own, run wherever sync is on, and it is one finite
//! state machine held as a table: five states (off, idle, syncing, waiting,
//! `signed_out`) and the events that move between them. A cell says the next state
//! and names an effect, and an effect returns the next event or none. Every
//! (state, event) cell is filled: one that cannot happen is none, and is counted
//! and ignored when it comes. The state is in `state.json` before an effect starts,
//! so a crash resumes from a named state, and time enters only as events, so tests
//! drive every wait.
//!
//! Cost: one Google authorisation per process, one small `changes` call per tick, a
//! round only when something changed, and the Drive change token is taken after a
//! round that pushed, so a push does not cause a second one. Nothing runs while sync
//! is off: the watch exits.

use std::collections::VecDeque;
use std::path::Path;
use std::time::SystemTime;

use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

use crate::sync::drive::Drive;
use crate::sync::engine::Outcome;
use crate::sync::error::{Result, SyncError};
use crate::sync::journal::journal_name;
use crate::sync::local::Local;
use crate::sync::state::{self, FsmState, SyncState};

/// How often a machine checks: a change made on one machine reaches the others within this.
pub const TICK_MS: i64 = 30_000;
/// The wait after a failure, doubling to the maximum, so an offline machine asks Drive a few times an hour at most.
pub const BACKOFF_MIN_MS: i64 = 30_000;
pub const BACKOFF_MAX_MS: i64 = 600_000;
/// A failure that usually passes (no network just after a wake) is said from this many in a row.
pub const PASSING_FAILURES: i64 = 3;
/// How often a signed-out watch looks at the record, for `sync on` or `sync off`; it asks Drive nothing.
pub const SIGNED_OUT_POLL_MS: i64 = 60_000;
/// What `cdeck sync status` and the editor say when Google no longer accepts the sign-in.
pub const SIGNED_OUT_MESSAGE: &str = "Google no longer accepts this machine's sign-in, so it cannot sync. Run `cdeck sync on` to sign in again.";

#[derive(Debug)]
pub enum Event {
    /// The watch begins, or `sync on` ran again: connect, then a round.
    Start,
    /// The timer fired: in idle, look for a change; in waiting, test the deadline.
    Tick,
    /// The backoff ended: a round.
    Deadline,
    /// Something changed here or in Drive: a round.
    Changed,
    /// A round ended: take the change token past its own push.
    RoundOk(Box<Done>),
    /// A round or a look threw: back off.
    RoundFailed(SyncError),
    /// Google refused the refresh token, or there is no sign-in: stop asking.
    AuthRevoked,
    /// `sync off` ran: the watch ends.
    SignOff,
}

/// What a round left for the step after it.
#[derive(Debug)]
pub struct Done {
    pub outcome: Outcome,
    pub pending_before: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Open,
    Look,
    RunRound,
    TakeToken,
    NoteFailure,
    BackoffGate,
    SaySignedOut,
    Forget,
}

/// One cell of the table: the next state and the effect to run, `None` for a transition that cannot happen.
fn cell(state: FsmState, event: &Event) -> Option<(FsmState, Option<Effect>)> {
    use Effect::{BackoffGate, Forget, Look, NoteFailure, Open, RunRound, SaySignedOut, TakeToken};
    use FsmState::{Idle, Off, SignedOut, Syncing, Waiting};
    Some(match (state, event) {
        (Off | Idle | Syncing | Waiting | SignedOut, Event::Start) => (Idle, Some(Open)),
        (Off, Event::SignOff) => (Off, None),
        (Idle, Event::Tick) => (Idle, Some(Look)),
        (Idle, Event::Changed)
        | (Syncing, Event::Tick | Event::Changed)
        | (Waiting, Event::Deadline) => (Syncing, Some(RunRound)),
        (Syncing, Event::RoundOk(_)) => (Idle, Some(TakeToken)),
        (Idle | Syncing, Event::RoundFailed(_)) => (Waiting, Some(NoteFailure)),
        (Waiting, Event::Tick) => (Waiting, Some(BackoffGate)),
        (Idle | Syncing | Waiting, Event::AuthRevoked) => (SignedOut, Some(SaySignedOut)),
        (SignedOut, Event::Tick | Event::AuthRevoked) => (SignedOut, None),
        (Idle | Syncing | Waiting | SignedOut, Event::SignOff) => (Off, Some(Forget)),
        _ => return None,
    })
}

/// How long until the next wake in each state; `None`: never (a round is in flight, or the watch is off).
fn wake_ms(state: FsmState, every: i64, now: i64, retry_at: Option<i64>) -> Option<i64> {
    match state {
        FsmState::Off | FsmState::Syncing => None,
        FsmState::Idle => Some(every),
        FsmState::Waiting => Some((retry_at.unwrap_or(now) - now).max(0)),
        FsmState::SignedOut => Some(SIGNED_OUT_POLL_MS),
    }
}

/// What the watch needs from outside itself; tests give their own.
pub struct Deps<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    /// A Drive for the stored sign-in, or `None` when there is none.
    pub connect: &'a dyn Fn() -> Result<Option<Box<dyn Drive>>>,
    /// One round on a Drive.
    pub round: &'a dyn Fn(&dyn Drive) -> Result<Outcome>,
    pub now: &'a dyn Fn() -> i64,
    /// A person asked to join: tell them where they look.
    pub notify: &'a dyn Fn(&str, &str),
    pub label: String,
}

struct Ctx<'a> {
    deps: Deps<'a>,
    connection: Option<Box<dyn Drive>>,
    session: Option<String>,
    machine: String,
    failures: i64,
    retry_at: Option<i64>,
    rejected: Option<i64>,
    dirty: bool,
    state: FsmState,
    stopped: bool,
}

/// The machine on this machine's record.
pub struct Watch<'a> {
    ctx: Ctx<'a>,
    queue: VecDeque<Event>,
}

impl<'a> Watch<'a> {
    /// Resume where the record left off: a backoff keeps its deadline; a crash in a round starts afresh.
    pub fn resume(deps: Deps<'a>) -> Result<Self> {
        let record = state::read(deps.home, &deps.label)?;
        Ok(Self {
            ctx: Ctx {
                deps,
                connection: None,
                session: None,
                machine: record.machine,
                failures: record.fsm.failures,
                retry_at: record.fsm.retry_at,
                rejected: Some(record.fsm.rejected),
                dirty: false,
                state: record.fsm.state,
                stopped: false,
            },
            queue: VecDeque::new(),
        })
    }

    #[must_use]
    pub const fn state(&self) -> FsmState {
        self.ctx.state
    }

    /// Whether the watch has ended: sync was turned off.
    #[must_use]
    pub const fn stopped(&self) -> bool {
        self.ctx.stopped
    }

    /// Queue an event and step until no event is owed.
    pub fn send(&mut self, event: Event) {
        self.queue.push_back(event);
        while let Some(event) = self.queue.pop_front() {
            let next = match self.step(event) {
                Ok(next) => next,
                Err(error) => Some(Event::RoundFailed(error)),
            };
            if let Some(next) = next {
                self.queue.push_front(next);
            }
            if self.ctx.dirty
                && let Err(error) = self.ctx.persist(&[])
            {
                tracing::warn!(%error, "the sync record could not be written");
            }
        }
    }

    /// One (state, event) cell.
    fn step(&mut self, event: Event) -> Result<Option<Event>> {
        let Some((to, effect)) = cell(self.ctx.state, &event) else {
            self.ctx.rejected = Some(self.ctx.rejected.unwrap_or(0) + 1);
            self.ctx.dirty = true;
            tracing::warn!(
                state = self.ctx.state.as_str(),
                ?event,
                "an event that cannot happen in this state was ignored"
            );
            return Ok(None);
        };
        if to != self.ctx.state {
            self.ctx.state = to;
            self.ctx.dirty = true;
            self.ctx.persist(&[])?;
        }
        match effect {
            Some(effect) => self.ctx.run(effect, event),
            None => Ok(None),
        }
    }

    /// Which event a wake means, read from the record another process may have changed.
    #[must_use]
    pub fn event_of_wake(&self, record: &SyncState) -> Event {
        if record.fsm.state == FsmState::Off {
            Event::SignOff
        } else if record.session != self.ctx.session {
            Event::Start
        } else {
            Event::Tick
        }
    }

    /// Milliseconds to the next wake, `None` when there is none.
    #[must_use]
    pub fn next_wake_ms(&self, every: i64) -> Option<i64> {
        if self.ctx.stopped {
            return None;
        }
        wake_ms(
            self.ctx.state,
            every,
            (self.ctx.deps.now)(),
            self.ctx.retry_at,
        )
    }

    /// One wake: read the record and send what it means.
    pub fn wake(&mut self) {
        let event = state::read(self.ctx.deps.home, &self.ctx.deps.label)
            .map_or(Event::Tick, |record| self.event_of_wake(&record));
        self.send(event);
    }
}

impl Ctx<'_> {
    fn connection(&self) -> Result<&dyn Drive> {
        self.connection
            .as_deref()
            .ok_or_else(|| SyncError::local("the watch has no connection"))
    }

    /// Write the machine's state and `fields` into the record, unless another process ended this
    /// watch's say over it in the meantime (`sync off`, or a `sync on` with a new session): then
    /// that process has the last word and the watch only reads.
    fn persist(&mut self, fields: &[Field]) -> Result<bool> {
        let latest = state::read(self.deps.home, &self.deps.label)?;
        if self.session.is_some()
            && (latest.session != self.session || latest.fsm.state == FsmState::Off)
        {
            return Ok(false);
        }
        let rejected = *self.rejected.get_or_insert(latest.fsm.rejected);
        let (fsm_state, failures, retry_at) = (self.state, self.failures, self.retry_at);
        state::update(self.deps.home, &self.deps.label, |s| {
            s.fsm.state = fsm_state;
            s.fsm.failures = failures;
            s.fsm.retry_at = retry_at;
            s.fsm.rejected = rejected;
            for field in fields {
                match field {
                    Field::PageToken(t) => s.page_token = Some(t.clone()),
                    Field::Fingerprint(f) => s.fingerprint = Some(f.clone()),
                    Field::LastError(e) => s.last_error = Some(e.clone()),
                }
            }
        })?;
        self.dirty = false;
        Ok(true)
    }

    fn run(&mut self, effect: Effect, event: Event) -> Result<Option<Event>> {
        match effect {
            Effect::Open => self.open(),
            Effect::Look => self.look(),
            Effect::RunRound => self.run_round(),
            Effect::TakeToken => match event {
                Event::RoundOk(done) => self.take_token(&done),
                _ => Ok(None),
            },
            Effect::NoteFailure => match event {
                Event::RoundFailed(error) => self.note_failure(&error),
                _ => Ok(None),
            },
            Effect::BackoffGate => Ok(self
                .retry_at
                .is_some_and(|at| (self.deps.now)() >= at)
                .then_some(Event::Deadline)),
            Effect::SaySignedOut => {
                self.connection = None;
                self.failures = 0;
                self.retry_at = None;
                self.dirty = true;
                self.persist(&[Field::LastError(SIGNED_OUT_MESSAGE.to_owned())])?;
                tracing::warn!("signed out; no more rounds until `cdeck sync on`");
                Ok(None)
            }
            Effect::Forget => {
                self.connection = None;
                self.stopped = true;
                Ok(None)
            }
        }
    }

    /// Read the sign-in once and hold it; make sure a round follows.
    fn open(&mut self) -> Result<Option<Event>> {
        let record = state::read(self.deps.home, &self.deps.label)?;
        record.session.clone_into(&mut self.session);
        record.machine.clone_into(&mut self.machine);
        self.failures = 0;
        self.retry_at = None;
        self.dirty = true;
        self.connection = None;
        Ok(Some(if self.connect()? {
            Event::Changed
        } else {
            Event::AuthRevoked
        }))
    }

    /// Hold a connection and a change token, made now where an earlier try failed; `false` when no
    /// sign-in is stored.
    fn connect(&mut self) -> Result<bool> {
        if self.connection.is_none() {
            self.connection = (self.deps.connect)()?;
        }
        if self.connection.is_none() {
            return Ok(false);
        }
        let record = state::read(self.deps.home, &self.deps.label)?;
        if record.page_token.is_none() {
            let token = self.connection()?.start_page_token()?;
            self.persist(&[Field::PageToken(token)])?;
        }
        Ok(true)
    }

    /// Ask Drive what changed since the last look, and compare the local files' times.
    fn look(&mut self) -> Result<Option<Event>> {
        let record = state::read(self.deps.home, &self.deps.label)?;
        let changes = self
            .connection()?
            .changes(record.page_token.as_deref().unwrap_or_default())?;
        let fingerprint = local_fingerprint(self.deps.home, self.deps.env);
        self.persist(&[
            Field::PageToken(changes.page_token),
            Field::Fingerprint(fingerprint.clone()),
        ])?;
        let moved = !changes.names.is_empty()
            || record.fingerprint.as_deref() != Some(fingerprint.as_str());
        Ok(moved.then_some(Event::Changed))
    }

    fn run_round(&mut self) -> Result<Option<Event>> {
        if !self.connect()? {
            return Ok(Some(Event::AuthRevoked));
        }
        let before = state::read(self.deps.home, &self.deps.label)?;
        let outcome = (self.deps.round)(self.connection()?)?;
        Ok(Some(Event::RoundOk(Box::new(Done {
            outcome,
            pending_before: before.pending,
        }))))
    }

    /// After a round that pushed, take the change token past the push, so the watch's own write is
    /// not read as a change. A change to another machine's file that landed during the round is
    /// still a change: one more round.
    fn take_token(&mut self, done: &Done) -> Result<Option<Event>> {
        let mut foreign = false;
        if !done.outcome.pushed.is_empty() {
            let token = state::read(self.deps.home, &self.deps.label)?
                .page_token
                .unwrap_or_default();
            let changes = self.connection()?.changes(&token)?;
            let own = [
                journal_name(&self.machine),
                format!("device-{}.json", self.machine),
                crate::link::book::names_of(&self.machine)[0].clone(),
            ];
            foreign = changes.names.iter().any(|n| !own.contains(n));
            self.persist(&[Field::PageToken(changes.page_token)])?;
        }
        // What the round itself wrote here is not a change made since.
        self.persist(&[Field::Fingerprint(local_fingerprint(
            self.deps.home,
            self.deps.env,
        ))])?;
        let known: Vec<&str> = done
            .pending_before
            .iter()
            .filter_map(|p| p.get("machine").and_then(Value::as_str))
            .collect();
        for request in &done.outcome.pending {
            let machine = request
                .get("machine")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !known.contains(&machine) {
                let text = |n: &str| {
                    request
                        .get(n)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                (self.deps.notify)(&text("label"), &text("code"));
            }
        }
        self.failures = 0;
        self.retry_at = None;
        self.dirty = true;
        Ok(foreign.then_some(Event::Changed))
    }

    /// Record the failure and its backoff; a refused refresh token ends the asking.
    fn note_failure(&mut self, error: &SyncError) -> Result<Option<Event>> {
        self.failures += 1;
        let exponent = u32::try_from(self.failures - 1).unwrap_or(u32::MAX).min(20);
        let wait = BACKOFF_MAX_MS.min(BACKOFF_MIN_MS.saturating_mul(1_i64 << exponent));
        self.retry_at = Some((self.deps.now)() + wait);
        self.dirty = true;
        if error.is_passing() && self.failures < PASSING_FAILURES {
            self.persist(&[])?;
        } else {
            self.persist(&[Field::LastError(error.to_string())])?;
        }
        tracing::warn!(%error, failures = self.failures, wait_ms = wait, "round failed; backing off");
        Ok(error.is_signed_out().then_some(Event::AuthRevoked))
    }
}

enum Field {
    PageToken(String),
    Fingerprint(String),
    LastError(String),
}

fn mtime_ms(path: &Path) -> String {
    let ms = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    // JavaScript prints an integral time without a fraction.
    if ms.fract() == 0.0 {
        format!("{ms:.0}")
    } else {
        ms.to_string()
    }
}

/// The times of everything a local change to synced state writes.
#[must_use]
pub fn local_fingerprint(home: &Home, env: &Env) -> String {
    let mut paths = vec![
        home.registry(),
        home.root().join("accounts.json"),
        home.route_table(),
    ];
    paths.extend(Local::new(home, env).key_profile_files());
    // Then a digest of the synced configuration and memory's modification times: a change the
    // watcher missed still starts a round at the next tick.
    format!(
        "{},c{},a{}",
        paths
            .iter()
            .map(|p| mtime_ms(p))
            .collect::<Vec<_>>()
            .join(","),
        crate::sync::config::files::fingerprint(env),
        // Where the others can dial this machine.
        crate::link::book::addresses(home).join("+")
    )
}

/// A system notification that a machine asks to join, so the person at the new machine does not
/// wait on someone who never looks at a terminal. Best effort: where there is no notifier,
/// `sync status` and the editor still show it.
pub fn notify_join(label: &str, code: &str) {
    let text = format!(
        "{label} asks to sync your profiles (code {} {}). Approve in VS Code or run: cdeck sync approve",
        code.get(..3).unwrap_or(code),
        code.get(3..).unwrap_or_default()
    );
    let spawned = if cfg!(target_os = "macos") {
        let script = format!(
            "display notification {} with title \"cdeck\"",
            Value::String(text)
        );
        std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .spawn()
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("notify-send")
            .args(["cdeck", &text])
            .spawn()
    } else {
        return;
    };
    if let Ok(mut child) = spawned {
        let _ = child.wait();
    }
}

#[cfg(test)]
mod watch_tests;
