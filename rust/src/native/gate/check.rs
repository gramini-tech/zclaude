//! Auto mode: a call that leaves the fence is judged by a small model that sees what the person
//! asked for. It can only refuse or let pass; where no model can be asked, the person is.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};

use super::act::Act;
use crate::native::cancel::Cancel;
use crate::native::drive::Asker;
use crate::native::model::NoReply;
use crate::router::safeguard::{self, ToolCall};
use crate::session::block::say_all;
use crate::session::event::{Body, Event};
use crate::session::reading::live;

/// What the ledger and the router know the check by.
pub const WHY: &str = "command check";
/// The tiers asked, cheapest first.
const TIERS: [&str; 2] = ["T4", "T3"];
const LIMIT: Duration = Duration::from_secs(safeguard::TIMEOUT_SECS);

/// What the check says of an act: nothing, or why it is refused.
pub type Flag = Option<String>;

/// Judge `acts` by their number; an error when no model could.
pub async fn judge(
    asker: &Asker,
    acts: &[&Act],
    events: &[Event],
    context: &Value,
    cancel: &Cancel,
) -> Result<BTreeMap<usize, Flag>, String> {
    let calls: Vec<ToolCall> = acts
        .iter()
        .map(|act| ToolCall {
            id: format!("call-{}", act.part),
            name: act.tool.clone(),
            input: act.whole(),
            truncated: false,
        })
        .collect();
    let said = safeguard::transcript(&messages(events));
    let mut why = String::new();
    for tier in TIERS {
        let body = safeguard::check_request(tier, &calls, &said, Some(context));
        let reply = match tokio::time::timeout(LIMIT, asker.once(WHY, &body, cancel)).await {
            Ok(Ok(reply)) => json!({ "content": reply.parts }),
            Ok(Err(NoReply::Cancelled(_))) => return Err("it was stopped".to_owned()),
            Ok(Err(NoReply::Program(_))) => continue,
            Ok(Err(NoReply::TooLong)) => {
                "it is too long for the check".clone_into(&mut why);
                continue;
            }
            Ok(Err(NoReply::Failed(fault))) => {
                why = fault.what;
                continue;
            }
            Err(_) => {
                "the check took too long".clone_into(&mut why);
                continue;
            }
        };
        let verdicts = safeguard::verdicts_in(&reply).unwrap_or_default();
        let each = calls.iter().zip(acts).map(|(call, act)| {
            let verdict = verdicts.get(&call.id)?;
            let flag = verdict.flagged.then(|| {
                let why = verdict.explanation.clone();
                why.unwrap_or_else(|| "it was not asked for".to_owned())
            });
            Some((act.part, flag))
        });
        // One that it left out is not passed.
        if let Some(all) = each.collect() {
            return Ok(all);
        }
        "the check gave no verdict".clone_into(&mut why);
    }
    Err(why)
}

/// The conversation as the check reads it.
fn messages(events: &[Event]) -> Vec<Value> {
    let message = |role: &str, content: Value| Some(json!({ "role": role, "content": content }));
    let events = live(events);
    let parent = events.iter().find_map(|event| match &event.body {
        Body::Opened(opened) => opened.parent.clone(),
        _ => None,
    });
    events
        .into_iter()
        .filter_map(|event| match &event.body {
            Body::Said { by, content, .. } if by.leads(parent.as_ref()) => {
                message("user", json!(say_all(content)))
            }
            Body::Replied { parts, .. } => message("assistant", json!(parts)),
            Body::Ran { shown, .. } => message(
                "user",
                json!([{ "type": "tool_result", "content": say_all(shown) }]),
            ),
            _ => None,
        })
        .collect()
}
