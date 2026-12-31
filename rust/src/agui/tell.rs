//! A session's log told in AG-UI, event by event. The same log always gives the same messages,
//! wherever a reader begins and however it was cut; only the runs they stand in may be cut otherwise.

use serde_json::{Value, json};

use super::event::{Event as Told, Interrupt, Kind, Object, Outcome, RunFinished};
use super::patch;
use super::words;
use crate::harness::Delta;
use crate::session::ask::{Ask, Want, form};
use crate::session::event::{Body, Event, Fault, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::options::Chosen;
use crate::session::reading::{CHILD, Glance, Reading as _, State, live};

mod agents;
mod parts;
mod reply;
mod state;
mod stream;
mod talk;

use agents::Agents;
use stream::Stream;
use talk::Talk;

/// Before the name of what cdeck adds to the standard: in metadata, and in kinds of activities.
pub const OURS: &str = "cdeck";

/// All events of the log up to the one that is told, for one that changes what came before it.
pub type Past<'a> = &'a dyn Fn() -> Vec<Event>;

#[derive(Debug)]
pub struct Teller {
    glance: Glance,
    chosen: Chosen,
    talk: Talk,
    agents: Agents,
    /// The state as it was told last.
    state: Value,
    stream: Stream,
}

impl Teller {
    #[must_use]
    pub fn of(session: &SessionId) -> Self {
        Self {
            glance: Glance::default(),
            chosen: Chosen::default(),
            talk: Talk::default(),
            agents: Agents::default(),
            state: json!({}),
            stream: Stream::of(session),
        }
    }

    /// The last event that was told.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.stream.seq
    }

    /// Tell one event. One that was told before changes nothing.
    pub fn event(&mut self, event: &Event, past: Past<'_>) {
        if event.seq <= self.stream.seq {
            return;
        }
        self.stream.at(event);
        self.glance.take(event);
        self.chosen.take(event);
        if matches!(event.body, Body::Rewound { .. }) {
            self.went_back(&past());
        }
        let list = self.glance.list();
        self.talk.event(event, list, &mut self.stream);
        let of_members = match &event.body {
            Body::Said { .. } => true,
            Body::Told { key, .. } => key.starts_with(CHILD),
            _ => false,
        };
        if of_members {
            self.agents.follow(list.children(), &mut self.stream);
        }
        if let Some(end) = self.end_by(&event.body) {
            self.finish(end);
        }
    }

    /// Tell words that are on their way: the event that holds them comes later.
    pub fn word(&mut self, delta: &Delta) {
        self.talk.word(delta, &mut self.stream);
    }

    /// What is to be sent, with the state as it is now.
    pub fn take(&mut self) -> Vec<Told> {
        self.tell_state();
        if self.stream.is_open() && !self.goes_on() {
            self.finish(Ok(self.outcome()));
        }
        self.stream.take()
    }

    fn went_back(&mut self, events: &[Event]) {
        let still = live(events);
        self.glance = Glance::of(still.iter().copied());
        self.chosen = Chosen::default();
        for event in still {
            self.chosen.take(event);
        }
    }

    fn tell_state(&mut self) {
        let now = state::of(&self.glance, &self.chosen);
        let delta = patch::between(&self.state, &now);
        if !delta.is_empty() {
            self.state = now;
            self.stream.say(Kind::StateDelta { delta });
        }
    }

    /// Whether something is at work that has not stopped for an answer.
    fn goes_on(&self) -> bool {
        self.talk.replies.is_writing() || matches!(self.glance.state(), State::Working { .. })
    }

    /// How the run ends with this event, where it does.
    fn end_by(&self, body: &Body) -> Option<End> {
        let end = match body {
            Body::Ended { how, .. } => how,
            Body::Asked(_) | Body::Answered { .. } if !self.goes_on() => &TurnEnd::Done,
            _ => return None,
        };
        Some(match end {
            TurnEnd::Done => Ok(self.outcome()),
            TurnEnd::Stopped => Ok(Outcome::Cancelled),
            TurnEnd::Refused => Err(Fault::new("The model refused.")),
            TurnEnd::Failed(fault) => Err(fault.clone()),
        })
    }

    fn outcome(&self) -> Outcome {
        let open = self.glance.out().asks;
        if open.is_empty() {
            let pending_tool_call_ids = Vec::new();
            return Outcome::Success {
                pending_tool_call_ids,
            };
        }
        let interrupts = open.iter().map(|open| interrupt(&open.ask)).collect();
        Outcome::Interrupt { interrupts }
    }

    fn finish(&mut self, end: End) {
        self.talk.cut(&mut self.stream);
        if !matches!(end, Ok(Outcome::Interrupt { .. })) {
            self.talk.leave_nothing_open(&mut self.stream);
        }
        self.agents.suspend(&mut self.stream);
        self.tell_state();
        let run_id = self.stream.begin();
        let usage = Vec::new();
        let marks = json!({ "fault": end.as_ref().err() });
        let kind = match end {
            Ok(outcome) => Kind::RunFinished(RunFinished {
                thread_id: self.stream.thread.clone(),
                run_id,
                outcome: Some(outcome),
                usage,
            }),
            Err(fault) => Kind::RunError {
                message: words::fault(&fault),
                code: None,
                usage,
            },
        };
        self.stream.end(kind, marks);
    }
}

type End = Result<Outcome, Fault>;

/// An ask as the standard knows it.
#[must_use]
pub fn interrupt(ask: &Ask) -> Interrupt {
    let reason = match &ask.want {
        Want::Permit { .. } => "permission",
        Want::Form { .. } | Want::Text => "question",
        Want::Other(_) => "other",
    };
    Interrupt {
        id: ask.id.to_string(),
        reason: reason.to_owned(),
        message: Some(form::words(ask)),
        tool_call_id: None,
        response_schema: form::schema(ask),
        // An interrupt that has expired could not be answered any more; our asks can.
        expires_at: None,
        metadata: Some(Object::from_iter([(OURS.to_owned(), json!(ask))])),
    }
}
