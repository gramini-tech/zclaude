//! Runs the calls of a reply, and watches for a model that goes round in circles.

use serde_json::{Value, json};

use super::hold::halted;
use super::{Loop, Mind, beside};
use crate::native::command::{only_reads, parts};
use crate::native::gate::hooks;
use crate::native::opinion::{command_of, is_check};
use crate::native::tools::list::product::{is_due, is_settled_by};
use crate::native::tools::{self, Tool as _, Touch};
use crate::session::event::{Call, Fault, TurnEnd};
use crate::session::log::LogError;

/// The same call with the same result this often gets a word, and this often ends the turn.
const REPEATS_TOLD: u32 = 3;
const REPEATS_END: u32 = 6;
/// The key of the fact that says what a question is for.
const QUESTION: &str = "question";

impl Loop {
    /// The calls that are to run now, and that their work has begun. Nothing takes effect before
    /// the reply that asks for it is kept.
    async fn ready_for(&self, called: Vec<Call>) -> Result<Vec<Call>, LogError> {
        self.before(&called)?;
        self.journal.settled().await?;
        self.begins(&called)?;
        Ok(called)
    }

    /// Run a reply's calls: those that only read or lint all at once, the others one by one, in
    /// order.
    pub(super) async fn run(
        &mut self,
        called: Vec<Call>,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let mut called = self.ready_for(called).await?;
        if is_due(&self.cx) {
            called.sort_by_key(|call| !is_settled_by(call));
        }
        let only_searches = called.iter().all(looks) && called.iter().any(is_search);
        mind.track.is_open = true;
        mind.track.has_changed = false;
        self.ran |= called.iter().any(is_running);
        for group in beside::groups(called) {
            // Something urgent may have come while the last one ran. A stop ends the wait, and the
            // calls that are left see it themselves.
            self.stand_still(&self.cx.cancel).await?;
            if let Some(end) = self.run_all(group, mind).await? {
                return Ok(Some(end));
            }
        }
        let has_changed = mind.track.has_changed;
        self.may_ask(only_searches && !has_changed, mind)?;
        Ok(self.hooks_hear_all(mind).await)
    }

    /// The hooks hear of all calls of a reply together, and may end the turn there.
    async fn hooks_hear_all(&self, mind: &mut Mind) -> Option<TurnEnd> {
        let calls = std::mem::take(&mut mind.batch);
        let about = || json!({ "tool_calls": calls });
        let heard = self.cx.gate.told(hooks::AFTER_ALL, "", about, &self.cx);
        let heard = heard.await;
        let halt = self.cx.gate.take_halt();
        let refused = heard.denies().then_some(heard.reason);
        halt.or(refused).map(|why| halted(&why))
    }

    /// Say once a turn that a question does the searching for less, beside the first reply that did
    /// nothing but search: after it the lines themselves would be read.
    fn may_ask(&self, only_searches: bool, mind: &mut Mind) -> Result<(), LogError> {
        let is_small = tools::look::is_as_small(&self.wish().tier);
        if only_searches
            && !is_small
            && !self.guide().is_light()
            && !self.cx.past.is_off()
            && mind.once.insert(QUESTION)
        {
            self.tell(
                QUESTION,
                "You are searching. Put the rest of it into one `ask` of `look`, before you read whole files: what you are about to change, and all that you have to see for it. A small model finds the places and you get their lines, for about half of what reading your way there costs. If you know the lines already, read them.",
            )?;
        }
        Ok(())
    }

    /// Run calls that may run at the same time.
    async fn run_all(
        &mut self,
        group: Vec<Call>,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let mut running = tokio::task::JoinSet::new();
        for call in group {
            running.spawn(beside::ran(call, self.cx.clone()));
        }
        while let Some(ended) = running.join_next().await {
            // The tool's own code failed: the call stays without a result, which the model is told
            // as such.
            let ended = ended.inspect_err(|error| tracing::error!(%error, "a tool broke"));
            let Ok(ran) = ended else { continue };
            let ran = ran?;
            self.follow_up(&ran, &mut mind.track).await?;
            mind.track.has_changed |= ran.has_changed;
            if self.cx.gate.laws().hooks.listen(hooks::AFTER_ALL) {
                mind.batch.push(json!({
                    "tool_name": ran.call.name, "tool_input": ran.call.input,
                    "tool_use_id": ran.call.id, "tool_response": ran.said,
                }));
            }
            if let Some(end) = self.count(ran.call, ran.said, mind)? {
                return Ok(Some(end));
            }
        }
        Ok(self.cx.gate.take_halt().map(|why| halted(&why)))
    }

    /// Watch for a model that does the same thing over and over.
    fn count(
        &self,
        call: Call,
        said: String,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let now = (call.name, call.input, said);
        if mind.last.as_ref() == Some(&now) {
            mind.repeats += 1;
        } else {
            mind.repeats = 1;
            mind.last = Some(now);
        }
        if mind.repeats == REPEATS_TOLD {
            self.tell(
                "repeat",
                "The same call has now given the same result three times. Do something else, or say what is in the way.",
            )?;
        }
        Ok((mind.repeats >= REPEATS_END).then(|| {
            TurnEnd::Failed(Fault::new(
                "The model made the same call six times with the same result, so the turn was ended.",
            ))
        }))
    }
}

/// Whether a call looks at the project by itself: with a command that is no check, or with `look`.
fn looks(call: &Call) -> bool {
    match command_of(&call.name, &call.input) {
        Some(command) => !is_check(command),
        None => call.name == tools::look::Look.name() && !tools::look::asks(&call.input),
    }
}

/// Whether it does not know yet where to look. Models put programs of every kind between those that
/// search, so one that reads is enough.
fn is_search(call: &Call) -> bool {
    let is_reading = |op: &Value| op.get("read").is_some();
    match command_of(&call.name, &call.input) {
        Some(command) => parts(command).iter().any(|part| only_reads(part)),
        None => !tools::look::operations(&call.input).iter().all(is_reading),
    }
}

fn is_running(call: &Call) -> bool {
    tools::find(&call.name).is_some_and(|t| t.touch(&call.input) == Touch::Run)
}
