//! Calling what a server has: a tool, a prompt that it keeps ready, a resource that it shows.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::asks::Questions;
use super::search::names;
use super::shown::{said_in, schema, shown};
use super::slot::Slot;
use super::{Cx, Done, fleet, locked};
use crate::native::mcp::{Card, McpError, Prompt};
use crate::session::block::{Block, say_all};
use crate::session::event::RunEnd;

/// Call a tool, named as server.tool.
pub async fn call(name: &str, input: &Value, cx: &Cx) -> Done {
    let found = name.split_once('.');
    let slot = found.and_then(|(server, tool)| Some((cx.more.slot(server)?, tool)));
    match (slot, fleet::called(name)) {
        (Some((slot, tool)), _) => called(&slot, tool, input, cx).await,
        (None, Some(what)) => fleet::call(what, input, cx).await,
        (None, None) => Done::failed(format!(
            "There is no {name:?}: name it as server.tool. The servers are: {}.",
            names(cx.more.servers.get().iter().map(|s| &*s.server.name))
        )),
    }
}

async fn called(slot: &Arc<Slot>, tool: &str, input: &Value, cx: &Cx) -> Done {
    let name = &slot.server.name;
    let (person, none) = (Questions::new(name, cx), json!({}));
    let input = Some(input).filter(|input| !input.is_null());
    let said = slot
        .call(tool, input.unwrap_or(&none), &cx.cancel, &person)
        .await;
    locked(&cx.more.met).insert(name.clone());
    match said {
        Ok(result) => cx.blocking(move |cx| shown(&result, cx)).await,
        Err(error) => failed(tool, slot, error),
    }
}

/// What `tool` of `server` answers to a hook, as text; an error is why there is no answer.
pub async fn said_by(server: &str, tool: &str, input: &Value, cx: &Cx) -> Result<String, String> {
    let slot = cx.more.slot(server);
    let slot = slot.ok_or_else(|| format!("there is no server {server}"))?;
    let person = Questions::new(server, cx);
    let said = slot.call(tool, input, &cx.cancel, &person).await;
    let result = said.map_err(|error| format!("{server}: {error}"))?;
    let done = cx.blocking(move |cx| shown(&result, cx)).await;
    in_words(&done)
}

fn in_words(done: &Done) -> Result<String, String> {
    let text = say_all(&done.shown);
    match done.how {
        RunEnd::Ok => Ok(text),
        _ => Err(text),
    }
}

/// What the prompts of servers are called up by: `mcp__server__prompt`.
const PROMPT: &str = "mcp__";

/// The prompts on these cards, each with the name it is called up by.
pub fn prompts_of(cards: impl IntoIterator<Item = (String, Card)>) -> Vec<(String, Prompt)> {
    let named = |(server, card): (String, Card)| {
        let name = move |prompt: &Prompt| format!("{PROMPT}{server}__{}", prompt.name);
        let prompts = card.prompts.into_iter();
        prompts.map(move |prompt| (name(&prompt), prompt))
    };
    cards.into_iter().flat_map(named).collect()
}

/// Whether a server is known by the name that something is called up with.
#[must_use]
pub fn is_a_prompt(name: &str, cx: &Cx) -> bool {
    let named = name
        .strip_prefix(PROMPT)
        .and_then(|name| name.split_once("__"));
    named.is_some_and(|(server, _)| cx.more.slot(server).is_some())
}

/// The prompt that is called up as `name`, with what follows it for what it takes; `None` when
/// no server has it.
pub async fn prompt(name: &str, rest: &str, cx: &Cx) -> Option<Result<Vec<Block>, String>> {
    let (server, prompt) = name.strip_prefix(PROMPT)?.split_once("__")?;
    let slot = cx.more.slot(server)?;
    let takes = locked(&slot.card).as_ref().and_then(|card| {
        let known = card.prompts.iter().find(|p| p.name == prompt)?;
        Some(known.takes.clone())
    })?;
    let (given, person) = (given_for(&takes, rest), Questions::new(server, cx));
    let said = match slot.ready(&cx.cancel).await {
        Ok(client) => client.prompt(prompt, &given, &cx.cancel, &person).await,
        Err(error) => Err(error),
    };
    let said = said.map(|result| said_in(&result, cx));
    Some(said.map_err(|error| format!("{server}: {error}.")))
}

/// What the resource `uri` of `server` holds; `None` when there is no such server.
pub async fn resource(server: &str, uri: &str, cx: &Cx) -> Option<Done> {
    let slot = cx.more.slot(server)?;
    let person = Questions::new(server, cx);
    let said = match slot.ready(&cx.cancel).await {
        Ok(client) => client.read(uri, &cx.cancel, &person).await,
        Err(error) => Err(error),
    };
    Some(match said {
        Ok(result) => shown(&result, cx),
        Err(error) => Done::failed(format!("{server}: {error}.")),
    })
}

/// A word for each thing that is taken; the last gets all the rest.
fn given_for(takes: &[String], rest: &str) -> Map<String, Value> {
    let words = rest.trim().splitn(takes.len().max(1), char::is_whitespace);
    let given = takes.iter().zip(words).filter(|(_, word)| !word.is_empty());
    given
        .map(|(name, word)| (name.clone(), word.trim().into()))
        .collect()
}

fn failed(tool: &str, slot: &Slot, error: McpError) -> Done {
    let server = &slot.server.name;
    match error {
        McpError::Stopped => Done::stopped(),
        McpError::SignIn => Done::failed(format!(
            "{server}: {error}. Tell the user to type `/mcp login {server}` here; it works as soon as they are through."
        )),
        McpError::Said { message, .. } => {
            let known = locked(&slot.card).as_ref().and_then(|card| {
                let tool = card.tools.iter().find(|t| t.name == tool)?;
                Some(format!("\nIts input: {}", schema(&tool.input)))
            });
            Done::failed(format!(
                "{server}.{tool}: {message}{}",
                known.unwrap_or_default()
            ))
        }
        error => Done::failed(format!("{server}: {error}.")),
    }
}
