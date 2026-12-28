//! Runs the calls of a reply, and watches for a model that goes round in circles.

use super::{Loop, Mind, beside, halted};
use crate::native::tools::{self, Tool as _, Touch};
use crate::session::event::{Call, Fault, TurnEnd};
use crate::session::log::LogError;

/// The same call with the same result this often gets a word, and this often ends the turn.
const REPEATS_TOLD: u32 = 3;
const REPEATS_END: u32 = 6;
/// So many replies in a row that only look are told of the question that does it for them.
const LOOKS: u32 = 2;
/// The key of that fact.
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
        let called = self.ready_for(called).await?;
        let only_looks = called.iter().all(is_look);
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
        self.may_ask(only_looks, mind)
    }

    /// Say once a turn that a question does the looking for less, where one reply after the other
    /// only looked.
    fn may_ask(&self, only_looks: bool, mind: &mut Mind) -> Result<Option<TurnEnd>, LogError> {
        mind.looks = if only_looks { mind.looks + 1 } else { 0 };
        let is_cheap = tools::look::is_as_small(&self.wish().tier);
        if mind.looks >= LOOKS && !is_cheap && !self.cx.past.is_off() && mind.once.insert(QUESTION)
        {
            self.tell(
                QUESTION,
                "Your last replies only looked, and each carried this whole conversation. What you still have to see, put into one `ask` of `look`: what you are about to change, and all that you need to know for it.",
            )?;
        }
        Ok(None)
    }

    /// Run calls that may run at the same time.
    async fn run_all(
        &self,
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
            self.follow_up(&ran).await?;
            mind.track.has_changed |= ran.has_changed;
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

/// Whether a call looks at the project, and asks nobody to.
fn is_look(call: &Call) -> bool {
    call.name == tools::look::Look.name() && !tools::look::asks(&call.input)
}

fn is_running(call: &Call) -> bool {
    tools::find(&call.name).is_some_and(|t| t.touch(&call.input) == Touch::Run)
}
