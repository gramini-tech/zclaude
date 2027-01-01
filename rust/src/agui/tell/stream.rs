//! What is told, in runs: one begins with the first thing said where none is open.

use serde_json::Value;

use crate::agui::OURS;
use crate::agui::event::{Event as Told, Kind, Object, RunStarted, VERSION};
use crate::session::event::Event;
use crate::session::ids::SessionId;

#[derive(Debug)]
pub(super) struct Stream {
    pub(super) thread: String,
    /// The event that is told, or was last.
    pub(super) seq: u64,
    at_ms: u64,
    run: Option<String>,
    /// The event at which a run was begun last, and how many were before it at the same one.
    begun: (u64, u32),
    out: Vec<Told>,
}

impl Stream {
    pub(super) fn of(session: &SessionId) -> Self {
        Self {
            thread: session.to_string(),
            seq: 0,
            at_ms: 0,
            run: None,
            begun: (0, 0),
            out: Vec::new(),
        }
    }

    /// `event` is told from here on.
    pub(super) const fn at(&mut self, event: &Event) {
        self.seq = event.seq;
        self.at_ms = event.at_ms;
    }

    /// The name of what is told of an event that has none of its own.
    pub(super) fn name(&self) -> String {
        format!("{}.{}", self.thread, self.seq)
    }

    pub(super) const fn is_open(&self) -> bool {
        self.run.is_some()
    }

    /// The run that is open, begun where none is.
    pub(super) fn begin(&mut self) -> String {
        if let Some(run) = &self.run {
            return run.clone();
        }
        // An event that ended one may be followed by words before the next event.
        let before = if self.begun.0 == self.seq {
            self.begun.1 + 1
        } else {
            0
        };
        self.begun = (self.seq, before);
        let run = format!("{}.{before}", self.name());
        let started = RunStarted {
            thread_id: self.thread.clone(),
            run_id: run.clone(),
            protocol_version: Some(VERSION.to_owned()),
        };
        self.out.push(Kind::RunStarted(started).into());
        self.run = Some(run.clone());
        run
    }

    /// Say the last thing of a run.
    pub(super) fn end(&mut self, kind: Kind, ours: Value) {
        self.mark(kind, ours);
        self.run = None;
    }

    pub(super) fn say(&mut self, told: impl Into<Told>) {
        self.begin();
        self.out.push(told.into());
    }

    /// Say something with the event that it is, and what else is known of it.
    pub(super) fn mark(&mut self, kind: Kind, ours: Value) {
        let more = match ours {
            Value::Object(ours) => ours,
            _ => Object::new(),
        };
        let mut marks = Object::with_capacity(2 + more.len());
        marks.insert("seq".to_owned(), self.seq.into());
        marks.insert("at_ms".to_owned(), self.at_ms.into());
        marks.extend(more.into_iter().filter(|(_, value)| !value.is_null()));
        self.say(Told {
            timestamp: Some(self.at_ms),
            metadata: Some(Object::from_iter([(OURS.to_owned(), marks.into())])),
            ..kind.into()
        });
    }

    pub(super) fn take(&mut self) -> Vec<Told> {
        std::mem::take(&mut self.out)
    }
}
