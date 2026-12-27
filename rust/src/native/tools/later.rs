//! `later`: be woken again, at a time or once a command succeeds. The turn ends meanwhile, so
//! waiting costs nothing.

use std::path::Path;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, Tool, Touch};
use crate::native::gate::act::Act;
use crate::native::wake;
use crate::session::block::Block;
use crate::session::event::{self, Body, WakeResult};
use crate::session::ids::ItemId;

pub struct Later;

/// The daemon starts a session again whose log is at most this old, so no wake is further away.
const SECONDS_MAX: f64 = 7.0 * 24.0 * 3600.0;
/// A check costs a process each time.
const CHECK_SECONDS_MIN: f64 = 5.0;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Input {
    Drop {
        drop: String,
    },
    Set {
        seconds: f64,
        prompt: String,
        check: Option<String>,
    },
}

impl Tool for Later {
    fn name(&self) -> &'static str {
        "later"
    }

    fn about(&self) -> &'static str {
        "Be woken with `prompt` after `seconds`, for work that has to wait or is done again and again: end your turn after it. With `check`, that command is run every `seconds` without you, for a day at most, and you wake once it exits 0. A wake comes once; set the next one in its turn. A command in the background needs none: you are told when it ends. `drop` calls a wake off by its name."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "seconds": { "type": "number" },
                "prompt": { "type": "string", "description": "What to do then, with all you need to know for it" },
                "check": { "type": "string" },
                "drop": { "type": "string", "description": "A wake to call off, such as w1" }
            }
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        Touch::Write
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let Some(prompt) = input.get("prompt") else {
            return vec![];
        };
        let wake = json!({ "delaySeconds": input.get("seconds"), "prompt": prompt });
        let check = input.get("check").and_then(Value::as_str);
        let mut acts = vec![Act::harmless("ScheduleWakeup", wake)];
        acts.extend(check.map(|command| Act::run(command, None)));
        acts
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        cx.whole(input, set_or_dropped)
    }
}

fn set_or_dropped(input: &Value, cx: &Cx) -> Done {
    let done = match serde_json::from_value(input.clone()) {
        Ok(Input::Drop { drop }) => called_off(&drop, cx),
        Ok(Input::Set {
            seconds,
            prompt,
            check,
        }) => set(seconds, prompt.trim(), check, cx),
        Err(_) => Err("Give `seconds` and `prompt`, or `drop`.".to_owned()),
    };
    done.map_or_else(Done::failed, |said| Done::ok(vec![Block::text(said)]))
}

fn set(seconds: f64, prompt: &str, check: Option<String>, cx: &Cx) -> Result<String, String> {
    if !(1.0..=SECONDS_MAX).contains(&seconds) {
        return Err("`seconds` is between 1 and 604800, which is a week.".to_owned());
    }
    if prompt.is_empty() {
        return Err("`prompt` is empty: you would not know what to do then.".to_owned());
    }
    let check = check.filter(|c| !c.trim().is_empty());
    if check.is_some() && seconds < CHECK_SECONDS_MIN {
        return Err("A check is run every 5 seconds at most.".to_owned());
    }
    let id = next_id(cx)?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // at most a week
    let ms = (seconds * 1000.0) as u64;
    let said = match &check {
        None => format!("You are woken in {}, as {id}.", wake::span(ms)),
        Some(_) => format!(
            "The check runs every {} from then on, as {id}; you wake once it succeeds.",
            wake::span(ms)
        ),
    };
    let later = event::Later {
        id,
        due_ms: wake::now_ms() + ms,
        prompt: prompt.to_owned(),
        every_ms: check.is_some().then_some(ms),
        check,
    };
    let kept = cx.journal.append(Body::Later(later));
    kept.map_err(|error| error.to_string())?;
    Ok(said + of_children(cx))
}

fn next_id(cx: &Cx) -> Result<ItemId, String> {
    let events = cx.journal.events().map_err(|error| error.to_string())?;
    let is_later = |event: &&event::Event| matches!(event.body, Body::Later(_));
    let before = events.iter().filter(is_later).count();
    Ok(ItemId(format!("w{}", before + 1)))
}

/// A wake for a child's answer would be one too many.
fn of_children(cx: &Cx) -> &'static str {
    if cx.journal.children_at_work().is_empty() {
        ""
    } else {
        " Whoever is at work for you needs no wake: you are told when one answers."
    }
}

fn called_off(name: &str, cx: &Cx) -> Result<String, String> {
    let laters = cx.journal.laters();
    let Some(later) = laters.iter().find(|later| later.id.as_str() == name.trim()) else {
        let names: Vec<&str> = laters.iter().map(|later| later.id.as_str()).collect();
        return Err(if names.is_empty() {
            "No wake is set.".to_owned()
        } else {
            format!("There is no wake {name:?}. Set are {}.", names.join(", "))
        });
    };
    let woke = Body::Woke {
        later: later.id.clone(),
        late_ms: 0,
        result: WakeResult::Dropped,
    };
    let kept = cx.journal.append(woke);
    kept.map(|_| format!("{} is called off.", later.id))
        .map_err(|error| error.to_string())
}
