//! What is to become of one act: by the settings, the mode, and in auto mode by a model.

use std::path::Path;

use serde_json::json;

use super::Laws;
use super::act::{self, Act, Kind};
use super::case::{Case, Judged};
use super::check;
use super::grants::{Need, is_guard};
use super::hooks::{self, Decision, Heard};
use super::mode::Mode;
use super::rules::Says;
use crate::native::command::only_reads;

/// Why nothing but reading is done in plan mode.
const PLANNING: &str = "the session is in plan mode: only read and look into things, and write the draft of the plan. The user leaves plan mode when they agree with it";
/// Where a project keeps its plans, from its root, from the first draft on.
pub const PLANS: &str = "plans";

/// What is to become of an act.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Word {
    Yes,
    /// Leave is needed; in auto mode a model may give it.
    Leave {
        why: String,
    },
    /// The person is to say it themselves, this once.
    Person {
        why: String,
    },
    /// The person is to run it themselves.
    Hands,
    No(String),
}

impl Word {
    /// What the command check says, for an act that needs leave.
    fn checked(&mut self, flags: Result<Option<&Option<String>>, &String>) {
        let Self::Leave { why: needed } = self else {
            return;
        };
        *self = match flags {
            Ok(None) => return,
            Ok(Some(None)) => Self::Yes,
            Ok(Some(Some(why))) => Self::No(format!("the command check refused it: {why}")),
            Err(why) => Self::Leave {
                why: format!("{needed}; no model could check it ({why})"),
            },
        };
    }
}

impl Case<'_> {
    /// Why no hook need be asked about an act.
    pub(super) fn barred(&self, act: &Act) -> Option<String> {
        match &act.kind {
            Kind::Read(path) | Kind::Write(path) if self.laws.fence.hides(path) => {
                Some("logins are kept there".to_owned())
            }
            _ => match self.says(act) {
                Says::Deny(rule) => Some(refused_by(&rule)),
                _ => self.laws.only.refuses(act),
            },
        }
    }

    /// The rules of the settings, and those that a skill has lent for this turn.
    fn says(&self, act: &Act) -> Says {
        self.laws.rules.say(act).min(self.cx.lent.say(act))
    }

    /// The word on an act by the settings, what the hooks said and the mode.
    pub(super) fn word(&self, act: &Act, heard: Heard, mode: Mode) -> Word {
        let says = self.says(act);
        match (&says, heard.decision) {
            (Says::Deny(rule), _) => Word::No(refused_by(rule)),
            (Says::Ask(rule), _) => Word::Person {
                why: format!("the rule {rule} of the settings asks for it"),
            },
            (_, Some(Decision::Ask)) => Word::Person { why: heard.reason },
            (_, decision) => {
                let allowed = says == Says::Allow || decision == Some(Decision::Allow);
                self.by_mode(act, mode, allowed)
            }
        }
    }

    fn by_mode(&self, act: &Act, mode: Mode, allowed: bool) -> Word {
        let needs = match &act.kind {
            _ if mode == Mode::Bypass => Ok(None),
            Kind::Read(_) | Kind::Reach(_) => Ok(None),
            Kind::Run { command, outside } => {
                to_run(&self.laws, command, outside.as_deref(), mode, allowed)
            }
            Kind::Write(path) => to_write(&self.laws, path, mode, allowed),
            Kind::Other if allowed => Ok(None),
            Kind::Other => Ok(Some("what it does is known only to who made it".to_owned())),
        };
        match needs {
            Err(why) => Word::No(why.to_owned()),
            Ok(Some(why)) if !self.is_granted(act) => Word::Leave { why },
            Ok(_) => Word::Yes,
        }
    }

    fn is_granted(&self, act: &Act) -> bool {
        self.gate
            .grants
            .hold(&Need::of(act, self.laws.fence.named()))
    }

    /// Auto mode: let a model judge what would need the person's leave.
    pub(super) async fn check(&self, judged: &mut [Judged]) {
        let is_open = |one: &&mut Judged| matches!(one.word, Word::Leave { .. });
        let mut open: Vec<&mut Judged> = judged.iter_mut().filter(is_open).collect();
        let Some(asker) = self.gate.asker.as_ref().filter(|_| !open.is_empty()) else {
            return;
        };
        let context = json!({
            "permission_mode": Mode::Auto.word(),
            "cwd": self.cx.cwd,
            "trusted_directories": self.laws.fence.named(),
            "rules": self.laws.rules_text,
            "person_says": self.laws.auto.text,
        });
        let acts: Vec<&Act> = open.iter().map(|one| &one.act).collect();
        let outcome = match self.cx.blocking(|cx| cx.journal.events()).await {
            Ok(events) => check::judge(asker, &acts, &events, &context, &self.cx.cancel).await,
            Err(error) => Err(error.to_string()),
        };
        for one in &mut open {
            let flags = outcome.as_ref().map(|flags| flags.get(&one.act.part));
            one.word.checked(flags);
            self.was_refused(one).await;
        }
    }

    /// The hooks hear of an act that the check refused, and may have it tried again.
    async fn was_refused(&self, one: &mut Judged) {
        let Word::No(why) = &mut one.word else {
            return;
        };
        let about = json!({
            "tool_name": one.act.tool, "tool_input": one.act.input, "tool_use_id": self.id, "reason": why,
        });
        let heard = self.fire(hooks::REFUSED, &one.act, &about).await;
        if heard.own("retry") == Some(&json!(true)) {
            why.push_str(". A hook of the user's lets you try it again");
        }
        self.gate.pass_on(&heard, self.cx);
    }
}

fn refused_by(rule: &str) -> String {
    format!("the rule {rule} of the settings refuses it")
}

/// Why leave is needed for a command, if it is; an error is a no.
fn to_run(
    laws: &Laws,
    command: &str,
    outside: Option<&str>,
    mode: Mode,
    allowed: bool,
) -> Result<Option<String>, &'static str> {
    match (outside, laws.fence.missing()) {
        (None, _) if only_reads(command) => Ok(None),
        _ if mode == Mode::Plan => Err(PLANNING),
        (None, _) if mode == Mode::Auto && laws.auto.checks_all => {
            Ok(Some("the settings have every command checked".to_owned()))
        }
        (None, Some(missing)) if !allowed => Ok(Some(format!(
            "nothing holds commands inside the project: {missing}"
        ))),
        (None, _) => Ok(None),
        (Some(why), _) => {
            let why = why.trim_end().trim_end_matches('.');
            Ok(Some(format!("it has to run outside the fence: {why}")))
        }
    }
}

/// Whether a file is one of the project's plans, or belongs to them.
fn is_a_plan(laws: &Laws, path: &Path) -> bool {
    path.starts_with(act::real(&laws.places.root.join(PLANS)))
        && path.extension().is_some_and(|end| end == "md")
}

/// Why leave is needed to write a file, if it is; an error is a no.
fn to_write(
    laws: &Laws,
    path: &Path,
    mode: Mode,
    allowed: bool,
) -> Result<Option<String>, &'static str> {
    let why = match mode {
        Mode::Plan if is_a_plan(laws, path) => return Ok(None),
        Mode::Plan => return Err(PLANNING),
        _ if allowed => return Ok(None),
        _ if is_guard(path) => "it decides what may be done here",
        _ if !laws.fence.may_write(path) => "it is outside the project",
        _ if mode >= Mode::Edits => return Ok(None),
        _ => "it changes the project's files",
    };
    Ok(Some(why.to_owned()))
}
