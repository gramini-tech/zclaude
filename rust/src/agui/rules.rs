//! What the standard demands of a stream, event by event. A stream that breaks one of these rules
//! fails in a program that reads it by the standard.

use std::collections::{BTreeMap, BTreeSet};

use super::event::{Event, Kind, Outcome, RunFinished};

mod names;
mod parts;

use names::{Is, Names};

#[derive(Debug, Default)]
pub struct Rules {
    /// The thread and the run that is open.
    run: Option<(String, String)>,
    names: Names,
    /// The calls that this run began and nobody has answered.
    unanswered: BTreeSet<String>,
    /// The subagents that this run has named, and whether each is still at work.
    agents: BTreeMap<String, bool>,
}

type Kept = Result<(), String>;

fn need(holds: bool, why: impl FnOnce() -> String) -> Kept {
    if holds { Ok(()) } else { Err(why()) }
}

impl Rules {
    /// Take one event; the error names the rule that it breaks.
    pub fn take(&mut self, event: &Event) -> Kept {
        let begins = matches!(event.is, Kind::RunStarted(_) | Kind::RunError { .. });
        need(begins || self.run.is_some(), || {
            format!("outside of a run: {:?}", event.is)
        })?;
        if let Some(agent) = &event.subagent_run_id
            && !matches!(event.is, Kind::SubagentStarted { .. })
        {
            need(self.agents.get(agent) == Some(&true), || {
                format!("subagent {agent} is not at work")
            })?;
        }
        match &event.is {
            Kind::RunStarted(run) => {
                need(self.run.is_none(), || "a run in a run".to_owned())?;
                self.run = Some((run.thread_id.clone(), run.run_id.clone()));
                Ok(())
            }
            Kind::RunFinished(end) => self.finished(end),
            Kind::RunError { .. } => {
                self.over();
                Ok(())
            }
            Kind::MessagesSnapshot { messages } => {
                self.names.are(messages);
                Ok(())
            }
            _ => self.within(event),
        }
    }

    fn within(&mut self, event: &Event) -> Kept {
        match &event.is {
            Kind::TextMessageStart {
                message_id, role, ..
            } => self.names.opens(Is::Text(*role), message_id),
            Kind::TextMessageContent { message_id, .. } => self.names.text(message_id).map(|_| ()),
            Kind::TextMessageEnd { message_id } => {
                let is = self.names.text(message_id)?;
                self.names.closes(is, message_id)
            }
            Kind::ActivitySnapshot { message_id, .. } => self.names.names(Is::Activity, message_id),
            Kind::ActivityDelta { message_id, .. } => {
                need(self.names.is(message_id) == Some(Is::Activity), || {
                    format!("{message_id} is no activity")
                })
            }
            Kind::SubagentStarted { .. }
            | Kind::SubagentFinished { .. }
            | Kind::SubagentError { .. } => self.of_agent(event),
            _ => self.of_part(&event.is),
        }
    }

    fn of_agent(&mut self, event: &Event) -> Kept {
        let id = event.subagent_run_id.clone();
        let id = id.ok_or("an event of a subagent that it does not name")?;
        let begins = matches!(event.is, Kind::SubagentStarted { .. });
        need(!begins || !self.agents.contains_key(&id), || {
            format!("subagent {id} was named in this run already")
        })?;
        self.agents.insert(id, begins);
        Ok(())
    }

    fn finished(&mut self, end: &RunFinished) -> Kept {
        let this = (end.thread_id.clone(), end.run_id.clone());
        need(self.run.as_ref() == Some(&this), || {
            format!("{} is not the run that is open", end.run_id)
        })?;
        let left = self.names.left();
        need(left.is_none(), || format!("left open: {left:?}"))?;
        let at_work = self.agents.iter().find(|(_, at_work)| **at_work);
        need(at_work.is_none(), || format!("still at work: {at_work:?}"))?;
        let holds = match &end.outcome {
            None | Some(Outcome::Success { .. }) => self.unanswered.is_empty(),
            Some(Outcome::Interrupt { interrupts }) => !interrupts.is_empty(),
            Some(Outcome::Cancelled) => true,
        };
        need(holds, || {
            format!("{:?} with unanswered {:?}", end.outcome, self.unanswered)
        })?;
        self.over();
        Ok(())
    }

    fn over(&mut self) {
        self.run = None;
        self.names.close_all();
        self.unanswered.clear();
        self.agents.clear();
    }
}
