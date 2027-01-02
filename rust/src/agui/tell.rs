//! A session's log told in AG-UI, event by event. The same log always gives the same messages,
//! wherever a reader begins and however it was cut; only the runs they stand in may be cut otherwise.

use serde_json::json;

use super::event::{Event as Told, Interrupt, Kind, Object, Outcome, RunFinished};
use super::{OURS, words};
use crate::session::ask::{Ask, Want, form};
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Event, Fault, TurnEnd};
use crate::session::ids::{AskId, SessionId};
use crate::session::list::List;
use crate::session::live::Delta;
use crate::session::reading::{CHILD, Reading as _, State};

mod agents;
mod late;
mod parts;
mod reply;
mod standing;
mod state;
mod steps;
mod stream;
mod talk;
mod usage;

use agents::Agents;
use standing::Standing;
use steps::Steps;
use stream::Stream;
use talk::Talk;
use usage::Usage;

/// All events of the log up to the one that is told, for one that changes what came before it.
pub type Past<'a> = &'a dyn Fn() -> Vec<Event>;

#[derive(Debug)]
pub struct Teller {
    now: Standing,
    talk: Talk,
    agents: Agents,
    steps: Steps,
    usage: Usage,
    state: state::Told,
    stream: Stream,
}

impl Teller {
    #[must_use]
    pub fn of(session: &SessionId) -> Self {
        Self {
            now: Standing::default(),
            talk: Talk::default(),
            agents: Agents::default(),
            steps: Steps::default(),
            usage: Usage::default(),
            state: state::Told::default(),
            stream: Stream::of(session),
        }
    }

    /// The last event that was told.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.stream.seq
    }

    /// The question of that id, as long as it is open.
    #[must_use]
    pub fn ask(&self, id: &AskId) -> Option<&Ask> {
        self.now.glance.ask(id)
    }

    /// Its list as it stands.
    #[must_use]
    pub fn list(&self) -> &List {
        self.now.glance.list()
    }

    /// Tell one event. One that was told before changes nothing.
    pub fn event(&mut self, event: &Event, past: Past<'_>) {
        if event.seq <= self.stream.seq {
            return;
        }
        self.stream.at(event);
        if self.now.take(event, past) {
            self.tell_state();
        }
        let list = self.now.glance.list();
        self.talk.event(event, list, &mut self.stream);
        if let Some(words) = of_members(&event.body) {
            let call = |id: &_| self.talk.replies.call(id);
            let about = (words.as_str(), call);
            self.agents
                .follow(&self.now.glance, about, &mut self.stream);
        }
        match &event.body {
            Body::Said { .. } | Body::Listed(_) => self.steps.follow(list, &mut self.stream),
            Body::Replied {
                id,
                used: Some(used),
                ..
            } => self.usage.of(id, used),
            _ => {}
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

    fn tell_state(&mut self) {
        let delta = self.state.changes(&self.now);
        if !delta.is_empty() {
            self.stream.say(Kind::StateDelta { delta });
        }
    }

    /// Whether something is at work that has not stopped for an answer.
    fn goes_on(&self) -> bool {
        self.talk.replies.is_writing() || matches!(self.now.glance.state(), State::Working { .. })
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
            TurnEnd::Refused => Err(("refused", words::refused())),
            // The fault says since when it may work again.
            TurnEnd::Failed(fault) if fault.again_ms.is_some() => Err(("later", fault.clone())),
            TurnEnd::Failed(fault) => Err(("failed", fault.clone())),
        })
    }

    fn outcome(&self) -> Outcome {
        let open = self.now.glance.out().asks;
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
        self.agents.suspend(&self.now.glance, &mut self.stream);
        self.steps.end(&mut self.stream);
        self.tell_state();
        let run_id = self.stream.begin();
        let usage = self.usage.take();
        let marks = json!({ "fault": end.as_ref().err().map(|(_, fault)| fault) });
        let kind = match end {
            Ok(outcome) => Kind::RunFinished(RunFinished {
                thread_id: self.stream.thread.clone(),
                run_id,
                outcome: Some(outcome),
                usage,
            }),
            Err((code, fault)) => Kind::RunError {
                message: words::fault(&fault),
                code: Some(code.to_owned()),
                usage,
            },
        };
        self.stream.end(kind, marks);
    }
}

/// What a run has come to, or the kind of fault that ended it and the fault.
type End = Result<Outcome, (&'static str, Fault)>;

/// What was said of a member, where the event is about one. What the person says may begin a run, in
/// which those at work have to be named.
fn of_members(body: &Body) -> Option<String> {
    match body {
        Body::Said {
            by: Author::Session { .. },
            content,
            ..
        } => Some(say_all(content)),
        Body::Said { .. } => Some(String::new()),
        Body::Told { key, text, .. } => key.starts_with(CHILD).then(|| text.clone()),
        _ => None,
    }
}

/// An ask as the standard knows it.
#[must_use]
pub fn interrupt(ask: &Ask) -> Interrupt {
    let reason = match &ask.want {
        Want::Permit { .. } => "permission",
        Want::Run(_) => "run",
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
