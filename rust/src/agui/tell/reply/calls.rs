//! The calls of a reply while they are written: each is shown with what it is called with as far as
//! that has come.

use std::collections::BTreeMap;

use serde_json::Value;

use super::End;
use crate::agui::event::{Content, Event as Told, Kind};
use crate::session::event::Call;
use crate::session::ids::CallId;
use crate::session::live::{Called, Input};

/// One that is on its way.
#[derive(Debug)]
pub(super) struct Writing {
    id: CallId,
    /// What it is told as.
    name: String,
    input: String,
}

/// How often a call of that id was told and did not count.
#[derive(Debug, Default)]
pub(super) struct Voids(BTreeMap<CallId, u32>);

impl Voids {
    /// What the call of that id is told as that counts, or would.
    pub(super) fn name(&self, id: &CallId) -> String {
        match self.0.get(id) {
            None => id.to_string(),
            Some(before) => format!("{id}~{}", before + 1),
        }
    }
}

/// The calls of one reply, in their order.
#[derive(Debug, Default)]
pub(super) struct Calls(Vec<Writing>);

impl Calls {
    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Begin one, in the message of that name.
    pub(super) fn begin(&mut self, called: &Called, message: String, voids: &Voids) -> Told {
        let name = voids.name(&called.id);
        self.0.push(Writing {
            id: called.id.clone(),
            name: name.clone(),
            input: String::new(),
        });
        let start = Kind::ToolCallStart {
            tool_call_id: name,
            tool_call_name: called.name.clone(),
            parent_message_id: Some(message),
        };
        start.into()
    }

    /// More of what one is called with. One whose beginning was lost is told once it is whole.
    pub(super) fn say(&mut self, input: &Input) -> Option<Told> {
        let writing = self.0.iter_mut().find(|one| one.id == input.call)?;
        (!input.more.is_empty()).then(|| writing.say(&input.more))
    }

    /// End `call` as it became. Whether it was told while it was written, and came to that.
    pub(super) fn whole(&mut self, call: &Call, out: &mut Vec<Told>) -> bool {
        let is_it = |one: &mut Writing| one.id == call.id && one.may_become(&call.input);
        let Some(mut writing) = self.0.extract_if(.., is_it).next() else {
            return false;
        };
        if writing.input.trim().is_empty() {
            out.push(writing.say(&call.input.to_string()));
        }
        let tool_call_id = writing.name;
        out.push(Kind::ToolCallEnd { tool_call_id }.into());
        true
    }

    /// None of those that are left counts. A call that nobody answers keeps a run from ending, so each
    /// gets an empty result.
    pub(super) fn void(&mut self, why: &str, voids: &mut Voids, out: &mut Vec<Told>) {
        for one in self.0.drain(..) {
            *voids.0.entry(one.id).or_default() += 1;
            let void = |kind: Kind| Told {
                metadata: End::Void(why).marks(),
                ..kind.into()
            };
            out.push(void(Kind::ToolCallEnd {
                tool_call_id: one.name.clone(),
            }));
            out.push(void(Kind::ToolCallResult {
                message_id: format!("{}.none", one.name),
                tool_call_id: one.name,
                content: Content::Words(String::new()),
            }));
        }
    }
}

impl Writing {
    fn say(&mut self, more: &str) -> Told {
        self.input.push_str(more);
        let args = Kind::ToolCallArgs {
            tool_call_id: self.name.clone(),
            delta: more.to_owned(),
        };
        args.into()
    }

    /// Whether what was told of it is `input`, or nothing yet.
    fn may_become(&self, input: &Value) -> bool {
        let told = self.input.trim();
        told.is_empty() || serde_json::from_str::<Value>(told).is_ok_and(|told| told == *input)
    }
}
