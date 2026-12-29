//! Plan mode is the plan skill: what the person says there begins it, and the model is sent back
//! to a phase that is still open. A plan is made in no other way.

use super::news::Prompt;
use super::{Loop, Mind};
use crate::native::boot::skills::Skill;
use crate::native::facts::tell;
use crate::native::gate::mode::{Mode, set_by};
use crate::native::opinion::playbook;
use crate::native::prompt::{begun, key_of};
use crate::session::event::{Body, Event};
use crate::session::log::LogError;

/// The skill that leads plan mode.
const SKILL: &str = "plan";
/// Before the text of the skill, where plan mode has begun it.
const LEADS: &str = "The session is in plan mode, and a plan is made by this skill alone. Follow it for what the user says now.";

impl Loop {
    /// Whether the person plans here. A child of a session that plans reads for it.
    fn is_planning(&self) -> bool {
        self.cx.gate.mode() == Mode::Plan && self.journal.opened().parent.is_none()
    }

    /// Tell the skill with the first thing that is said in plan mode, unless the person has used it by
    /// its name.
    pub(super) async fn begins_plan(&self, said: &[Prompt]) -> Result<(), LogError> {
        let first = said.first().filter(|_| self.is_planning());
        let Some((item, _)) = first else {
            return Ok(());
        };
        if is_under_way(&self.journal.history().await?) {
            return Ok(());
        }
        let text = match self.plan_skill() {
            Some(skill) => begun(&skill, None, &self.cx).await,
            None => Err("it is not there".to_owned()),
        };
        let text = text.unwrap_or_else(|why| {
            format!("The skill {SKILL} cannot be used: {why}. Tell the user so, and plan nothing.")
        });
        let value = serde_json::Value::Bool(true);
        let text = format!("{LEADS}\n\n{text}");
        self.journal
            .append(tell(&key_of(item), value, text, None))?;
        Ok(())
    }

    fn plan_skill(&self) -> Option<Skill> {
        let skills = self.cx.more.skills.get();
        skills.iter().find(|skill| skill.name == SKILL).cloned()
    }

    /// Whether the list or the plan sends the model back at the end of a turn.
    pub(super) async fn leaves_open(&self, words: &str, mind: &mut Mind) -> Result<bool, LogError> {
        Ok(self.is_open_still(words, mind).await? || self.has_phase_open(mind).await?)
    }

    /// Whether the model is sent back to the plan: once for each phase that a turn gets to, and for
    /// what the person said that its record leaves out.
    async fn has_phase_open(&self, mind: &mut Mind) -> Result<bool, LogError> {
        if !self.is_planning() {
            return Ok(false);
        }
        let Some(skill) = self.plan_skill() else {
            return Ok(false);
        };
        let left = self.cx.blocking(move |cx| {
            let open = playbook::open_phase(&skill, cx).map(|phase| format!(
                "The plan is at {phase:?}. Go on with it, and use `more` with `skill: \"{SKILL}\"` when what it asks for is done. What only the user can say you `ask`."
            ));
            open.or_else(|| playbook::unrecorded(&skill, cx))
        });
        let Some(text) = left.await else {
            return Ok(false);
        };
        if mind.phase.as_ref() == Some(&text) {
            return Ok(false);
        }
        mind.phase = Some(text.clone());
        self.tell("phase", &text)?;
        Ok(true)
    }
}

/// Whether the skill was begun since plan mode was last entered.
fn is_under_way(events: &[Event]) -> bool {
    let mut was = None;
    let mut entered = 0;
    for event in events {
        let mode = set_by(event).or(was);
        if mode == Some(Mode::Plan) && was != mode {
            entered = event.seq;
        }
        was = mode;
    }
    let mut later = events.iter().filter(|event| event.seq > entered);
    later.any(|event| {
        matches!(&event.body, Body::Told { key, text, .. }
            if *key == playbook::stage_of(SKILL) || text.starts_with(LEADS))
    })
}
