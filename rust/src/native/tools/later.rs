//! `later`: be woken again, at a time or once a command succeeds. The turn ends meanwhile, so
//! waiting costs nothing.

use std::path::Path;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, Tool, Touch};
use crate::model::rhythm::Rhythm;
use crate::model::time::local_clock;
use crate::native::command::only_reads;
use crate::native::gate::act::Act;
use crate::native::opinion::{Step, Work};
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
    Again {
        every: String,
        prompt: String,
        check: Option<String>,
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
        "Be woken after `seconds` with `prompt`, all that you need to know then, for work that has to wait or comes again; end your turn after it. With `check`, that command is run every `seconds` without you, for a day at most, and you wake once it exits 0. Such a wake comes once. With `every` in place of `seconds`, a time (`5m`, `2h`) or a crontab line in the user's local time (`0 9 * * 1-5`), it comes again and again for a month, with `check` only when that exits 0. A `prompt` may begin with a /command. `drop` calls one off (w1)."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "seconds": { "type": "number" },
                "every": { "type": "string" },
                "prompt": { "type": "string" },
                "check": { "type": "string" },
                "drop": { "type": "string" }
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
        let check = input.get("check").and_then(Value::as_str);
        let mut acts = vec![match input.get("every") {
            Some(every) => Act::harmless(
                "CronCreate",
                json!({ "cron": every, "prompt": prompt, "recurring": true }),
            ),
            None => Act::harmless(
                "ScheduleWakeup",
                json!({ "delaySeconds": input.get("seconds"), "prompt": prompt }),
            ),
        }];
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
        Ok(Input::Again {
            every,
            prompt,
            check,
        }) => set_again(&every, prompt.trim(), check, cx),
        Ok(Input::Set {
            seconds,
            prompt,
            check,
        }) => set(seconds, prompt.trim(), check, cx),
        Err(_) => Err("Give `prompt` with `seconds` or `every`, or `drop`.".to_owned()),
    };
    done.map_or_else(Done::failed, |said| Done::ok(vec![Block::text(said)]))
}

const NO_PROMPT: &str = "`prompt` is empty: you would not know what to do then.";

/// Whether a wake can be set like that; why not, when it cannot.
fn may_be_set(seconds: f64, prompt: &str, check: Option<&str>, cx: &Cx) -> Result<(), String> {
    if !(1.0..=SECONDS_MAX).contains(&seconds) {
        return Err("`seconds` is between 1 and 604800, which is a week.".to_owned());
    }
    if prompt.is_empty() {
        return Err(NO_PROMPT.to_owned());
    }
    if check.is_some() && seconds < CHECK_SECONDS_MIN {
        return Err("A check is run every 5 seconds at most.".to_owned());
    }
    if check.is_none() && was_idle(cx) {
        return Err(IDLE.to_owned());
    }
    Ok(())
}

/// How long a wake comes again and again before it has to be asked for anew.
const AGAIN_MS: u64 = 30 * 24 * 3600 * 1000;

fn set_again(every: &str, prompt: &str, check: Option<String>, cx: &Cx) -> Result<String, String> {
    if prompt.is_empty() {
        return Err(NO_PROMPT.to_owned());
    }
    let now = wake::now_ms();
    let due_ms = Rhythm::of(every)?.next_ms(now);
    let due_ms = due_ms.ok_or_else(|| format!("{every:?} never comes."))?;
    let (id, at) = (next_id(cx)?, local_clock(due_ms, now));
    let later = event::Later {
        id: id.clone(),
        due_ms,
        prompt: prompt.to_owned(),
        check: given(check),
        every_ms: None,
        again: Some(event::Again {
            every: every.trim().to_owned(),
            until_ms: now + AGAIN_MS,
        }),
    };
    cx.journal
        .append(Body::Later(later))
        .map_err(|error| error.to_string())?;
    Ok(format!(
        "Set as {id}: first at {at}, then by itself each time, for 30 days."
    ))
}

fn given(check: Option<String>) -> Option<String> {
    check.filter(|command| !command.trim().is_empty())
}

fn set(seconds: f64, prompt: &str, check: Option<String>, cx: &Cx) -> Result<String, String> {
    let check = given(check);
    may_be_set(seconds, prompt, check.as_deref(), cx)?;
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
        again: None,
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

/// A look every so often costs the whole conversation each time, and a command nothing.
const IDLE: &str = "Not set: in this turn, which a wake began, you have only looked. Put into `check` what you looked for: a command that exits 0 once there is something for you to do. It runs at the same interval without you. If no command can tell, set the wake again as it is.";

/// Whether this turn was begun by a wake and did nothing but look. Said once for what the person
/// last asked: set again after that, a wake is as it was meant.
fn was_idle(cx: &Cx) -> bool {
    if cx.journal.woken().is_empty() {
        return false;
    }
    let look = |work: &Work<'_>| {
        let is_said = |event: &&&event::Event| matches!(&event.body, Body::Said { by, .. } if *by != event::Author::Harness);
        let said = work.events.iter().rev().find(is_said);
        let said = said.map_or(0, |event| event.seq);
        let was_told = |step: &Step<'_>| step.seq > said && step.said() == IDLE;
        said < work.turn_since() && work.now().all(only_looks) && !work.steps().iter().any(was_told)
    };
    cx.past.judge(cx, look).unwrap_or_default()
}

fn only_looks(step: &Step<'_>) -> bool {
    match step.command() {
        Some(command) => step.touched.is_empty() && only_reads(command),
        None => matches!(step.name, "look" | "web" | "later"),
    }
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
    let wanted = name.trim();
    let is_it = |later: &&event::Later| later.id.as_str() == wanted || later.series() == wanted;
    let Some(later) = laters.iter().find(is_it) else {
        let names: Vec<&str> = laters.iter().map(event::Later::series).collect();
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
    kept.map(|_| format!("{} is called off.", later.series()))
        .map_err(|error| error.to_string())
}
