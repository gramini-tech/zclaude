//! `more`: what is there beyond the fixed tools, found by searching: the tools of MCP servers and
//! the person's skills. Their definitions never enter the frozen prefix. A server starts when one
//! of its tools is used and stops when nobody has used it for a while; what it offers is known
//! from the last time it ran.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, Tool, Touch, kept};
use crate::native::gate::act::Act;
use crate::session::block::Block;

mod asks;
mod called;
mod form;
mod search;
mod shelf;
mod shown;
mod slot;
#[cfg(test)]
#[cfg(unix)]
mod tests;
mod way;

pub use called::{is_a_prompt, prompt, prompts_of, resource, said_by};
pub use shelf::Shelf;
pub use slot::{Slot, remembered};
pub use way::Way;

pub struct More;

#[derive(Debug, Default, Deserialize)]
struct Input {
    find: Option<String>,
    #[serde(rename = "use")]
    tool: Option<String>,
    #[serde(default, rename = "input")]
    args: Value,
    skill: Option<String>,
}

impl Tool for More {
    fn name(&self) -> &'static str {
        "more"
    }

    fn about(&self) -> &'static str {
        "What there is beyond these tools. `find` searches the tools of connected MCP servers and the skills by words, and gives each tool's input; empty, it lists all by name. `use` calls such a tool, as server.tool, with `input`. `skill` opens a skill by name: its text is then yours to follow."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "find": { "type": "string" },
                "use": { "type": "string" },
                "input": { "type": "object" },
                "skill": { "type": "string" }
            }
        })
    }

    fn touch(&self, input: &Value) -> Touch {
        // What another program's tool does, nobody here knows.
        if input.get("use").is_some() {
            Touch::Run
        } else {
            Touch::Read
        }
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let input: Input = serde_json::from_value(input.clone()).unwrap_or_default();
        match (input.tool, input.skill) {
            (Some(tool), _) => {
                // As hooks and rules know it.
                let name = format!("mcp__{}", tool.replacen('.', "__", 1));
                let given = if input.args.is_null() {
                    json!({})
                } else {
                    input.args
                };
                vec![Act::other(&name, given)]
            }
            (None, Some(skill)) => vec![Act::harmless("Skill", json!({ "skill": skill }))],
            _ => vec![],
        }
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(async move {
            let input: Input = match serde_json::from_value(input.clone()) {
                Ok(input) => input,
                Err(error) => return Done::failed(error.to_string()),
            };
            match (input.tool, input.skill, input.find) {
                (Some(tool), _, _) => called::call(&tool, &input.args, cx).await,
                (None, Some(skill), _) => cx.more.open(&skill, cx).await,
                (None, None, Some(words)) => Done::ok(vec![Block::text(cx.more.find(&words))]),
                (None, None, None) => Done::failed("Give `find`, `use` or `skill`."),
            }
        })
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
