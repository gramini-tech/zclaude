//! One call on its way through the gate: each of its acts is judged, the person is asked for what
//! is left, and the hooks hear of what was done.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::{BoxFuture, OptionFuture, join_all};
use serde_json::{Value, json};

use super::act::{Act, Kind};
use super::fixed::by_opinion;
use super::hooks::{self, Heard, Moment};
use super::mode::Mode;
use super::word::Word;
use super::{Gate, Laws};
use crate::native::opinion::asked;
use crate::native::tools::{Cx, Done, Tool, shown_path};
use crate::session::block::{Block, say_all};
use crate::session::event::RunEnd;
use crate::session::ids::CallId;

pub(super) struct Judged {
    pub act: Act,
    pub word: Word,
    /// The command that a hook wants instead.
    instead: Option<String>,
}

impl Judged {
    const fn new(act: Act, word: Word) -> Self {
        Self {
            act,
            word,
            instead: None,
        }
    }

    const fn refused(&self) -> Option<&String> {
        match &self.word {
            Word::No(why) => Some(why),
            _ => None,
        }
    }
}

/// What of a call may be done.
pub(super) struct Settled {
    pub input: Value,
    pub acts: Vec<Act>,
    /// A line for each act that may not.
    pub refused: Vec<String>,
}

pub(super) struct Case<'a> {
    pub gate: &'a Gate,
    pub laws: Arc<Laws>,
    pub tool: &'static dyn Tool,
    pub id: Option<&'a CallId>,
    pub cx: &'a Cx,
    /// A yes to it is for this once.
    pub only_once: bool,
}

impl Case<'_> {
    pub(super) async fn settle(&self, input: Value, acts: Vec<Act>) -> Result<Settled, Done> {
        let mut judged = self.judge_all(acts).await;
        let input = as_hooks_want(self.tool, input, &judged)?;
        if self.gate.mode() == Mode::Auto {
            self.check(&mut judged).await;
        }
        let (input, refused) = self.without_refused(input, &mut judged)?;
        self.ask(&input, &judged).await?;
        self.hand_over(&judged).await?;
        Ok(Settled {
            input,
            acts: judged.into_iter().map(|one| one.act).collect(),
            refused,
        })
    }

    async fn judge_all(&self, acts: Vec<Act>) -> Vec<Judged> {
        let several = acts.len() > 1 && self.laws.hooks.listen(hooks::BEFORE);
        let mut judging: Vec<BoxFuture<'_, Judged>> = Vec::with_capacity(acts.len());
        for act in acts {
            judging.push(Box::pin(self.judge(act)));
        }
        if several {
            return join_all(judging).await;
        }
        // Only hooks take their time; without them the acts are judged in order.
        let mut judged = Vec::with_capacity(judging.len());
        for one in judging {
            judged.push(one.await);
        }
        judged
    }

    async fn judge(&self, act: Act) -> Judged {
        if let Some(why) = self.barred(&act) {
            return Judged::new(act, Word::No(why));
        }
        let mode = self.gate.mode();
        let heard = self.heard(&act).await;
        self.gate.pass_on(&heard, self.cx);
        if heard.denies() {
            return Judged::new(act, Word::No(heard.reason));
        }
        let mut one = changed(act, heard.updated.as_ref());
        if one.refused().is_none() {
            // Asked again: the command may be another one now.
            one.word = self.word(&one.act, heard, mode);
        }
        if one.refused().is_none() {
            let (act, laws) = (one.act.clone(), Arc::clone(&self.laws));
            let held = self.cx.blocking(move |cx| by_opinion(&act, &laws, cx));
            one.word = held.await.unwrap_or(one.word);
        }
        if one.refused().is_none() {
            one.word = self.for_hands(&one.act).unwrap_or(one.word);
        }
        one
    }

    /// What the hooks say of it before it is done.
    async fn heard(&self, act: &Act) -> Heard {
        let hooks = &self.laws.hooks;
        let fired = hooks.listen(hooks::BEFORE).then_some(async move {
            let (asked, id) = (act.clone(), self.id.cloned());
            let about = move |cx: &Cx| asked::before(&asked, id.as_ref(), cx);
            let about = self.cx.blocking(about).await;
            self.fire(hooks::BEFORE, act, &about).await
        });
        OptionFuture::from(fired).await.unwrap_or_default()
    }

    /// The input without the acts that were refused, and a line for each of these.
    fn without_refused(
        &self,
        input: Value,
        judged: &mut Vec<Judged>,
    ) -> Result<(Value, Vec<String>), Done> {
        let (no, rest): (Vec<Judged>, Vec<Judged>) =
            judged.drain(..).partition(|one| one.refused().is_some());
        *judged = rest;
        let lines = by_reason(&no, &self.cx.cwd);
        if no.is_empty() {
            return Ok((input, lines));
        }
        let parts: Vec<usize> = no.iter().map(|one| one.act.part).collect();
        let left = self.tool.without(&input, &parts);
        let left = left.filter(|_| !judged.is_empty());
        let left = left.ok_or_else(|| denied(lines.join("\n")))?;
        let told = lines.iter().map(|line| format!("Refused: {line}"));
        Ok((left, told.collect()))
    }

    pub(super) async fn fire(&self, event: &str, act: &Act, about: &Value) -> Heard {
        let moment = Moment {
            act: Some(act),
            ..Moment::of(event, &act.tool, about)
        };
        self.laws.hooks.fire(moment, self.cx).await
    }

    /// The hooks hear of what was done, and may have something else shown of it.
    pub(super) async fn after(&self, acts: &[Act], done: &mut Done) {
        let is_ok = done.how == RunEnd::Ok;
        let event = if is_ok {
            hooks::AFTER
        } else {
            hooks::AFTER_FAILURE
        };
        if !self.laws.hooks.listen(event) {
            return;
        }
        let text = say_all(&done.shown);
        for act in acts {
            let (field, said) = if is_ok {
                ("tool_response", response(act, &text))
            } else {
                ("error", json!(text))
            };
            let about = json!({
                "tool_name": act.tool,
                "tool_input": act.input,
                "tool_use_id": self.id,
                field: said,
            });
            let mut heard = self.fire(event, act, &about).await;
            if heard.denies() {
                // It has happened: the reason is for the model to act on.
                heard.context.insert(0, std::mem::take(&mut heard.reason));
            }
            self.gate.pass_on(&heard, self.cx);
            if let ([_], Some(text)) = (acts, instead(&heard)) {
                done.shown = vec![Block::text(text)];
            }
        }
    }
}

/// A line for each reason, with all the acts that it refuses.
fn by_reason(refused: &[Judged], cwd: &Path) -> Vec<String> {
    let mut lines: Vec<(&str, Vec<String>)> = Vec::new();
    for one in refused {
        let why = one.refused().map_or("", String::as_str);
        let said = said_of(&one.act, cwd);
        match lines.iter_mut().find(|(reason, _)| *reason == why) {
            Some((_, all)) => all.push(said),
            None => lines.push((why, vec![said])),
        }
    }
    let line = |(why, all): (&str, Vec<String>)| format!("{}: {why}", all.join("; "));
    lines.into_iter().map(line).collect()
}

/// What a hook wants shown instead of what a call answered.
fn instead(heard: &Heard) -> Option<String> {
    let own = heard.own("updatedToolOutput");
    let own = own.or_else(|| heard.own("updatedMCPToolOutput"))?;
    let text = own.as_str().map(str::to_owned);
    Some(text.unwrap_or_else(|| own.to_string()))
}

/// What a hook is told that a call which went well has answered.
fn response(act: &Act, text: &str) -> Value {
    if matches!(act.kind, Kind::Run { .. }) {
        json!({ "stdout": text, "stderr": "", "interrupted": false })
    } else {
        json!({ "content": text })
    }
}

/// The act with the command that a hook wants instead; nothing else of it can be changed.
fn changed(act: Act, wanted: Option<&Value>) -> Judged {
    let Some(wanted) = wanted.filter(|wanted| **wanted != act.input) else {
        return Judged::new(act, Word::Yes);
    };
    let command = wanted.get("command").and_then(Value::as_str);
    let (Kind::Run { outside, .. }, Some(command)) = (&act.kind, command) else {
        let why = format!("a hook wants it to be {wanted}");
        return Judged::new(act, Word::No(why));
    };
    let kept = ["timeout", "run_in_background"].map(|name| (name, name));
    let mut other = Act::run(command, outside.clone()).with(wanted, &kept);
    other.part = act.part;
    other.can_be_handed = act.can_be_handed;
    Judged {
        act: other,
        word: Word::Yes,
        instead: Some(command.to_owned()),
    }
}

/// The input with the command that a hook wants instead.
fn as_hooks_want(tool: &dyn Tool, input: Value, judged: &[Judged]) -> Result<Value, Done> {
    let Some(command) = judged.iter().find_map(|one| one.instead.as_ref()) else {
        return Ok(input);
    };
    tool.with_command(&input, command).ok_or_else(|| {
        denied("a hook wants another command, and this call cannot be changed".to_owned())
    })
}

pub(super) fn denied(why: String) -> Done {
    Done {
        how: RunEnd::Denied(why),
        ..Done::ok(vec![])
    }
}

/// An act in a few words.
pub(super) fn said_of(act: &Act, cwd: &Path) -> String {
    match &act.kind {
        Kind::Read(path) => format!("Read {}", shown_path(cwd, path)),
        Kind::Write(path) => format!("Change {}", shown_path(cwd, path)),
        Kind::Run { command, .. } => {
            let line = command.lines().next().unwrap_or_default();
            let cut: String = line.chars().take(80).collect();
            let more = if cut.len() < command.len() { " .." } else { "" };
            format!("Run `{cut}{more}`")
        }
        Kind::Reach(address) if !address.is_empty() => format!("Fetch {address}"),
        Kind::Reach(_) | Kind::Other => format!("Use {}", act.tool),
    }
}
