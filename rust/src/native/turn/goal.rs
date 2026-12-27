//! The end of a turn while a goal stands.

use serde_json::{Value, json};

use super::Loop;
use crate::native::cancel::Cancel;
use crate::native::facts;
use crate::native::goal::{self, Goal, KEY, LIMIT, Look, ROUND, ROUNDS};
use crate::native::tools::shell::quietly;
use crate::session::block::Block;
use crate::session::event::Body;
use crate::session::ids::ItemId;
use crate::session::log::LogError;
use crate::session::reading::live;

const STANDS: &str = "It stands: say something and it goes on, or end it with /goal clear.";

/// What follows from a look at a goal.
enum Then {
    /// The person is told, and the work stops.
    Stop(String),
    Met,
    /// The model goes on, told this and shown what a command printed.
    Back(String, Option<String>),
}

/// The goal that is to be looked at now, how often it has been, and whether anything was run since.
struct Due {
    goal: Goal,
    rounds: usize,
    has_run: bool,
}

/// Why it is not looked at once more, after so many rounds.
fn enough(rounds: usize, has_run: bool) -> Option<Then> {
    let why = if rounds >= ROUNDS {
        format!("The goal is not reached after {ROUNDS} rounds, so the work stops here.")
    } else if rounds > 0 && !has_run {
        "Nothing more was tried for the goal, so the work stops here.".to_owned()
    } else {
        return None;
    };
    Some(Then::Stop(format!("{why} {STANDS}")))
}

fn after(goal: &Goal, look: Look) -> Then {
    match look {
        Look::Met => Then::Met,
        Look::Unknown(why) => Then::Stop(format!(
            "Whether the goal is reached is not known: {why}. It stands, and is looked at again after the next turn."
        )),
        Look::Missing(printed) if goal.is_command => {
            let text = format!(
                "The goal is not reached: `{}` does not succeed. Find the cause and go on, without changing what it checks; when it cannot be reached say plainly what is in the way.",
                goal.until
            );
            Then::Back(text, Some(printed))
        }
        Look::Missing(what) => {
            let text = format!(
                "The goal is not reached as far as the commands show: {what} Go on with it, and run what shows it; when it cannot be reached say plainly what is in the way."
            );
            Then::Back(text, None)
        }
    }
}

impl Loop {
    /// Look at the goal, if one stands; whether the model is sent back to work for it.
    pub(super) async fn is_short_of_goal(&self, cancel: &Cancel) -> Result<bool, LogError> {
        let Some(due) = self.goal()? else {
            return Ok(false);
        };
        let goal = due.goal;
        let then = match enough(due.rounds, due.has_run) {
            Some(stop) => stop,
            None => after(&goal, self.look(&goal, cancel).await?),
        };
        if cancel.is_cancelled() {
            return Ok(false);
        }
        self.follow(&goal, then)
    }

    /// Whoever is at work for it, or is to wake for it, goes on by itself.
    fn goal(&self) -> Result<Option<Due>, LogError> {
        let journal = &self.journal;
        let goes_on = self.cx.jobs.is_busy()
            || !journal.laters().is_empty()
            || !journal.children_at_work().is_empty();
        if goes_on || journal.opened().parent.is_some() {
            return Ok(None);
        }
        let events = journal.events()?;
        let events = live(&events);
        let (rounds, has_run) = goal::rounds(&events);
        Ok(goal::standing(&events).map(|goal| Due {
            goal,
            rounds,
            has_run,
        }))
    }

    fn follow(&self, goal: &Goal, then: Then) -> Result<bool, LogError> {
        let (told, said) = match then {
            Then::Stop(text) => (None, Some(text)),
            Then::Met => {
                let met = facts::tell(KEY, json!({ "met": goal.until }), String::new(), None);
                (Some(met), Some("The goal is reached.".to_owned()))
            }
            Then::Back(text, quoted) => (Some(facts::tell(ROUND, Value::Null, text, quoted)), None),
        };
        let is_back = said.is_none();
        let shown = said.map(|text| Body::Shown {
            id: ItemId::fresh(),
            asked: format!("/goal {}", goal.words()),
            blocks: vec![Block::text(text)],
        });
        for body in told.into_iter().chain(shown) {
            self.journal.append(body)?;
        }
        Ok(is_back)
    }

    async fn look(&self, goal: &Goal, cancel: &Cancel) -> Result<Look, LogError> {
        if !goal.is_command {
            let request = self
                .cx
                .past
                .with(&self.cx, |work| goal::request(work, goal))?;
            return Ok(goal::judge(self.drive.asker(), &request, cancel).await);
        }
        let (command, cx) = (goal.until.clone(), self.cx.clone());
        let ran = tokio::task::spawn_blocking(move || quietly(&command, LIMIT, &cx)).await;
        Ok(match ran {
            Ok((true, _)) => Look::Met,
            Ok((false, output)) => Look::Missing(output),
            Err(error) => Look::Unknown(error.to_string()),
        })
    }
}
