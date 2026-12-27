//! The person is asked for what needs their leave, all of a call at once.

use std::sync::Arc;

use serde_json::{Value, json};

use super::act::{Act, Kind};
use super::case::{Case, Judged, denied, said_of};
use super::grants::Need;
use super::hooks::{self, Decision};
use super::word::Word;
use crate::native::tools::{Answer, Done, hear};
use crate::session::ask::{Ask, Stops, Verdict, Want};
use crate::session::block::Block;
use crate::session::ids::AskId;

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
        self.notice(&ask.title);
        match hear(ask.clone(), self.cx).await {
            Err(error) => Err(Done::failed(error.to_string())),
            Ok(Answer::Stopped) => Err(Done::stopped()),
            Ok(Answer::Nobody) => Err(denied("nobody answered whether it may be done".to_owned())),
            Ok(Answer::Given(answer)) => self.answered(ask.verdict(&answer)),
        }
    }

    fn answered(&self, verdict: Verdict) -> Result<(), Done> {
        match verdict {
            Verdict::Allow(grant) => {
                self.gate.grants.add(&grant);
                Ok(())
            }
            Verdict::Deny(words) if words.trim().is_empty() => {
                Err(denied("the user said no".to_owned()))
            }
            Verdict::Deny(words) => Err(denied(format!("the user said no: {words}"))),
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
            id: AskId::fresh(),
            from: self.cx.journal.opened().id.clone(),
            about: None,
            title,
            why,
            want: Want::Permit {
                grants: self.gate.grants.offer(&needs, for_longer),
            },
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        }
    }

    /// Hooks that tell the person somewhere else are not waited for.
    fn notice(&self, title: &str) {
        if !self.laws.hooks.listen(hooks::NOTICE) {
            return;
        }
        let kind = "permission_prompt";
        let about = json!({ "message": title, "notification_type": kind });
        let (laws, mode) = (Arc::clone(&self.laws), self.gate.mode().theirs());
        tokio::spawn(async move {
            laws.hooks
                .fire(hooks::NOTICE, kind, None, mode, &about)
                .await
        });
    }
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
