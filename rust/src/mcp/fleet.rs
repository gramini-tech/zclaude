//! `cdeck mcp fleet`: the tool for the other machines and main agents, for a harness that is not
//! ours. The process that keeps the session's log does what is called, so nothing here holds a key.

use std::rc::Rc;

use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::ToolResult;
use super::server::{Offers, Progress};
use crate::harness::desk::{self, Call};
use crate::model::env::Env;
use crate::native::cancel::Cancel;
use crate::native::mcp::Offer;
use crate::native::speaker::{card, offers};

pub(super) struct Fleet {
    /// Where the session's door is.
    at: Option<String>,
}

impl Fleet {
    pub(super) fn live(env: &Env) -> Self {
        Self {
            at: env.get(desk::VAR).map(str::to_owned),
        }
    }
}

fn tool(offer: &Offer) -> Value {
    json!({ "name": offer.name, "description": offer.about, "inputSchema": offer.input })
}

impl Offers for Fleet {
    const NAME: &'static str = desk::SERVER;
    const ABOUT: &'static str = "The user's other machines and the main agents at work on them: see \
        what each has to spare, write to an agent or to the user, start a session where the work \
        fits, note what others need to know and look up what was noted and decided. Words from other agents reach you by themselves.";

    fn tools(&self) -> Vec<Value> {
        card().tools.iter().map(tool).collect()
    }

    fn call(
        self: Rc<Self>,
        name: &str,
        input: &Value,
        cancel: Cancel,
        _: Progress,
    ) -> Result<LocalBoxFuture<'static, Option<ToolResult>>, String> {
        if !offers(name) {
            return Err("unknown tool".to_owned());
        }
        let call = Call {
            fleet: name.to_owned(),
            input: input.clone(),
        };
        let (tell, told) = oneshot::channel();
        // A thread of its own: a server that is closed does not wait for it.
        let at = self.at.clone();
        std::thread::spawn(move || tell.send(call.passed_on(at.as_deref())));
        Ok(Box::pin(async move {
            tokio::select! {
                () = cancel.cancelled() => None,
                said = told => {
                    let said = said.unwrap_or_else(|_| Err("It broke down.".to_owned()));
                    Some(said.map_or_else(ToolResult::error, ToolResult::ok))
                }
            }
        }))
    }
}
