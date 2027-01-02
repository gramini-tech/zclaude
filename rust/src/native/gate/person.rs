//! The person is asked for what needs their leave, all of a call at once.

use serde_json::{Value, json};

use super::act::{Act, Kind};
use super::case::{Case, Judged, denied, said_of};
use super::grants::Need;
use super::hooks::{self, Decision};
use super::word::Word;
use crate::native::tools::{Answer, Cx, Done, hear};
use crate::session::ask::{Ask, Verdict, Want};
use crate::session::block::Block;

impl Case<'_> {
    /// Ask the person for what is left, all of a call at once.
    pub(super) async fn ask(&self, input: &Value, judged: &[Judged]) -> Result<(), Done> {
        let open = self.open(judged).await?;
        if open.is_empty() {
            return Ok(());
        }
        let (tool, given) = (self.tool, input.clone());
        let shown = self.cx.blocking(move |cx| tool.preview(&given, cx)).await;
        let ask = self.question(&open, shown.map_err(Done::failed)?);
        let answer = answer_to(&ask, self.cx).await?;
        self.answered(ask.verdict(&answer))
    }

    fn answered(&self, verdict: Verdict) -> Result<(), Done> {
        match verdict {
            Verdict::Allow(grant) => {
                self.gate.grants.add(&grant);
                Ok(())
            }
            Verdict::Deny(words) => Err(said_no(&words)),
        }
    }

    /// The acts that need leave and that no hook decides, each with why.
    async fn open<'j>(&self, judged: &'j [Judged]) -> Result<Vec<(&'j Judged, &'j String)>, Done> {
        let mut open = Vec::new();
        for one in judged {
            let (Word::Leave { why } | Word::Person { why }) = &one.word else {
                continue;
            };
            let more = json!({ "tool_name": one.act.tool, "tool_input": one.act.input });
            let heard = self.fire(hooks::PERMISSION, &one.act, &more).await;
            self.gate.pass_on(&heard, self.cx);
            match heard.decision {
                Some(Decision::Allow) => {}
                Some(Decision::Deny) => return Err(denied(heard.reason)),
                _ if one.act.is_unasked => {
                    let why =
                        format!("only the user can allow it, and they have the question ({why})");
                    return Err(denied(why));
                }
                _ => open.push((one, why)),
            }
        }
        Ok(open)
    }

    fn question(&self, open: &[(&Judged, &String)], shown: Vec<Block>) -> Ask {
        let named = self.laws.fence.named();
        let needs: Vec<Need> = open
            .iter()
            .map(|(one, _)| Need::of(&one.act, named))
            .collect();
        let is_leave = |(one, _): &(&Judged, &String)| matches!(one.word, Word::Leave { .. });
        let for_longer = !self.only_once && open.iter().all(is_leave);
        let mut why: Vec<Block> = Vec::new();
        for (one, reason) in open {
            let act = said_of(&one.act, &self.cx.cwd);
            why.push(Block::text(format!("{act}: {reason}.")));
            why.extend(in_full(&one.act));
        }
        why.extend(shown);
        let title = match open {
            [(one, _)] => format!("{}?", said_of(&one.act, &self.cx.cwd)),
            many => format!("Do these {} things?", many.len()),
        };
        Ask {
            why,
            ..Ask::new(
                self.cx.journal.opened().id.clone(),
                title,
                Want::Permit {
                    grants: self.gate.grants.offer(&needs, for_longer),
                },
            )
        }
    }
}

/// What the person answers; the error is how the call ends without an answer.
pub(super) async fn answer_to(ask: &Ask, cx: &Cx) -> Result<Value, Done> {
    notice("permission_prompt", ask.title.clone(), cx);
    match hear(ask.clone(), cx).await {
        Err(error) => Err(Done::failed(error.to_string())),
        Ok(Answer::Stopped) => Err(Done::stopped()),
        Ok(Answer::Nobody | Answer::Late) => {
            Err(denied("nobody answered whether it may be done".to_owned()))
        }
        Ok(Answer::Given(answer)) => Ok(answer),
    }
}

pub(super) fn said_no(words: &str) -> Done {
    let words = Some(words.trim()).filter(|words| !words.is_empty());
    let why = words.map_or_else(String::new, |words| format!(": {words}"));
    denied(format!("the user said no{why}"))
}

/// Have the hooks that tell the person somewhere else say `message` there. Nothing waits for them.
pub fn notice(kind: &'static str, message: String, cx: &Cx) {
    let cx = cx.clone();
    tokio::spawn(async move {
        let about = || json!({ "message": message, "notification_type": kind });
        cx.gate.told(hooks::NOTICE, kind, about, &cx).await
    });
}

/// What the person has to see whole before they agree.
fn in_full(act: &Act) -> Option<Block> {
    let (text, lang) = match &act.kind {
        Kind::Run { command, .. } => (command.clone(), "bash"),
        Kind::Other => {
            let input = serde_json::to_string_pretty(&act.input);
            (input.unwrap_or_default(), "json")
        }
        _ => return None,
    };
    Some(Block::Code {
        text,
        lang: Some(lang.to_owned()),
        at: None,
    })
}
