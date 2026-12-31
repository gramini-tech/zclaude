//! `ask`: a question that only the person can answer. The team says what it would choose and
//! whether that can be undone. If it can, it goes on with its own choice, and the person may
//! change it later; if not, only what the question is about stands still.

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Answer, Cx, Done, Tool, Touch, hear_within};
use crate::native::cancel::Cancel;
use crate::native::gate::act::Act;
use crate::session::ask::{self, Stops, Want};
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event, calls};
use crate::session::ids::{AskId, CallId};
use crate::session::journal::Journal;
use crate::session::log::LogError;

mod made;
mod word;

use made::{Input, made};
use word::{is_word, said, withdrawn, word};

pub struct Ask;

impl Tool for Ask {
    fn name(&self) -> &'static str {
        "ask"
    }

    fn about(&self) -> &'static str {
        "Ask the user what only they can decide and neither their words nor today's callers do: the facts in `why`, your own choice as `recommended`, its reason as `because`. If it can be changed later without loss (`undoable`), you go on with it and hear if they choose otherwise. If not, name in `stops` the one item that waits; without it all does. `tell` sends them a line; `answers`: to what they said meanwhile. `give` hands them files; an .html opens as a page."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "question": { "type": "string" },
                "why": { "type": "string" },
                "options": { "type": "array", "items": {
                    "type": "object",
                    "properties": { "label": { "type": "string" }, "help": { "type": "string" } }
                } },
                "many": { "type": "boolean" },
                "recommended": { "type": "string" },
                "because": { "type": "string" },
                "undoable": { "type": "boolean" },
                "stops": { "type": "string" },
                "tell": { "type": "string" },
                "answers": { "type": "boolean" },
                "give": { "type": "array", "items": { "type": "string" } }
            }
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        // In its place among the calls: what comes after it may depend on the answer.
        Touch::Write
    }

    fn acts(&self, input: &Value, cwd: &Path) -> Vec<Act> {
        if is_word(input) {
            return word(input).acts(cwd);
        }
        vec![Act::harmless(
            "AskUserQuestion",
            json!({ "questions": [input] }),
        )]
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(async move {
            match input.get("withdraw").and_then(Value::as_str) {
                Some(question) => withdrawn(question, input, cx),
                None if is_word(input) => {
                    cx.whole(input, |input, cx| said(word(input).told(&cx.into())))
                        .await
                }
                None => asked(input, cx).await,
            }
        })
    }
}

async fn asked(input: &Value, cx: &Cx) -> Done {
    let input: Input = match serde_json::from_value(input.clone()) {
        Ok(input) => input,
        Err(error) => {
            return Done::failed(format!(
                "Nothing was asked: {error}. A question needs `question`, `recommended` and `undoable`."
            ));
        }
    };
    let ask = made(&input, cx);
    let recommended = ask.recommended.clone().unwrap_or_default();
    let words = ask.say(&recommended);
    let (id, undoable, waits) = (ask.id.clone(), ask.undoable, ask.stops == Stops::All);
    if waits {
        return wait(ask, cx).await;
    }
    if let Err(error) = cx.journal.append(Body::Asked(ask)) {
        return Done::failed(error.to_string());
    }
    if !undoable {
        return Done::ok(vec![Block::text(
            "Asked. Work on what does not depend on it; the answer reaches you when it comes. If it settles itself, take it back: `withdraw` with its words, and the reason as `because`.",
        )]);
    }
    let assumed = Body::Answered {
        ask: id,
        by: Author::Harness,
        value: recommended,
        assumed: true,
    };
    match cx.journal.append(assumed) {
        Ok(_) => Done::ok(vec![Block::text(format!(
            "Go on with: {words}. The user sees that you assumed it, and you hear of it if they choose otherwise."
        ))]),
        Err(error) => Done::failed(error.to_string()),
    }
}

async fn wait(ask: ask::Ask, cx: &Cx) -> Done {
    let asked = ask.clone();
    let limit = cx.gate.laws().waits.answer;
    let answer = hear_within(ask, limit, cx).await;
    heard(&asked, answer, &cx.journal).await
}

/// The question that a call of this tool stood still for when its worker ended: the last call
/// without a result that was begun, and what it asked.
#[must_use]
pub fn left_open(journal: &Journal, events: &[&Event]) -> Option<(CallId, ask::Ask)> {
    let running = journal.running();
    let begun = events.iter().rev().find_map(|event| match &event.body {
        Body::Replied { parts, .. } => calls(parts).find(|call| running.contains(&call.id)),
        _ => None,
    });
    let call = begun.filter(|call| call.name == Ask.name())?;
    let question = call.input.get("question").and_then(Value::as_str)?;
    let open = journal.now().asks.into_iter().find(|ask| {
        ask.stops == Stops::All && matches!(ask.want, Want::Form { .. }) && ask.title == question
    })?;
    Some((call.id.clone(), open.ask))
}

/// Go on waiting for such an answer, and end the call with it.
pub async fn wait_on(
    call: CallId,
    ask: ask::Ask,
    journal: &Arc<Journal>,
    cancel: &Cancel,
) -> Result<(), LogError> {
    let answer = tokio::select! {
        answer = journal.answer_to(&ask.id, 0) => answer.map(|a| a.map_or(Answer::Nobody, Answer::Given)),
        () = cancel.cancelled() => journal.void(&ask.id).map(|()| Answer::Stopped),
    };
    let done = heard(&ask, answer, journal).await;
    journal.append(Body::Ran {
        call,
        how: done.how,
        shown: done.shown,
        full: None,
        touched: vec![],
    })?;
    Ok(())
}

async fn heard(asked: &ask::Ask, answer: Result<Answer, LogError>, journal: &Arc<Journal>) -> Done {
    match answer {
        Ok(Answer::Given(answer)) => Done::ok(vec![Block::text(format!(
            "{} answered: {}",
            who(&asked.id, journal).await,
            asked.say(&answer)
        ))]),
        Ok(Answer::Nobody) => Done::failed("Nobody answered."),
        Ok(Answer::Late) => Done::ok(vec![Block::text(
            "The user is away and has not answered. Go on with your own choice, and name it at the end.",
        )]),
        Ok(Answer::Stopped) => Done::stopped(),
        Err(error) => Done::failed(error.to_string()),
    }
}

/// Who gave the answer that counts.
async fn who(ask: &AskId, journal: &Arc<Journal>) -> &'static str {
    let events = journal.history().await.unwrap_or_default();
    let by_session = events.iter().rev().find_map(|event| match &event.body {
        Body::Answered { ask: of, by, .. } if of == ask => {
            Some(matches!(by, Author::Session { .. } | Author::Peer(_)))
        }
        _ => None,
    });
    if by_session == Some(true) {
        "The session that started you"
    } else {
        "The user"
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{cx, held};
    use super::*;
    use crate::session::block::say_all;
    use crate::session::event::RunEnd;
    use crate::session::order::{Order, What};

    fn answer(ask: &AskId, value: Value) -> Order {
        Order {
            id: "o".into(),
            by: Author::Owner { at: "deck".into() },
            what: What::Answer {
                ask: ask.clone(),
                value,
            },
        }
    }

    #[test]
    fn a_choice_that_can_be_undone_is_made_and_can_be_changed_later() {
        let (_dir, cx) = cx();
        let done = held(Ask.run(
            &json!({"question": "Which clock?", "options": ["UTC", {"label": "local"}], "recommended": "UTC", "undoable": true}),
            &cx,
        ));
        assert!(say_all(&done.shown).starts_with("Go on with: UTC."));
        let now = cx.journal.now();
        let ask = now.assumed[0].ask.id.clone();
        assert!(now.asks.is_empty() && cx.journal.unanswered().is_empty());
        cx.journal
            .take(&answer(&ask, json!({"answer": "local"})))
            .unwrap();
        assert_eq!(cx.journal.unanswered().len(), 1, "the team hears of it");
        let again = cx.journal.take(&answer(&ask, json!({"answer": "UTC"})));
        assert!(again.is_err(), "answered is answered");
        let events = crate::session::log::read(cx.journal.home(), &"s".into(), 0).unwrap();
        let said = events.iter().find_map(|e| match &e.body {
            Body::Said { content, .. } => Some(say_all(content)),
            _ => None,
        });
        assert!(
            said.unwrap()
                .contains("went on with: UTC\nMy answer is: local")
        );
    }

    #[test]
    fn a_line_for_the_phone_waits_for_nothing_and_no_line_is_none() {
        let (_dir, cx) = cx();
        let done = held(Ask.run(&json!({"tell": "The import is through."}), &cx));
        assert_eq!(done.how, RunEnd::Ok);
        let now = cx.journal.now();
        assert_eq!(now.asks.len(), 0);
        assert_eq!(now.rang.unwrap().text, "The import is through.");
        let done = held(Ask.run(&json!({"tell": " "}), &cx));
        assert_ne!(done.how, RunEnd::Ok);
    }

    #[test]
    fn a_question_that_has_settled_itself_is_taken_back_with_the_reason() {
        let (_dir, cx) = cx();
        let asks = json!({
            "question": "Which port?", "recommended": "8080", "because": "It is free.",
            "undoable": false, "stops": "server",
        });
        held(Ask.run(&asks, &cx));
        let open = cx.journal.now().asks;
        let words = crate::session::ask::form::words(&open[0].ask);
        assert_eq!(words, "Which port?\n\nRecommended: 8080. It is free.");
        let back = |question: &str| {
            let input = json!({ "withdraw": question, "because": "The config names it." });
            held(Ask.run(&input, &cx)).how
        };
        assert_ne!(back("Which name?"), RunEnd::Ok);
        assert_eq!(back("which port?"), RunEnd::Ok);
        assert_ne!(back("which port?"), RunEnd::Ok, "it is closed");
        let events = cx.journal.events().unwrap();
        let Body::Answered {
            by, value, assumed, ..
        } = &events.last().unwrap().body
        else {
            panic!("no answer");
        };
        assert_eq!((by, *assumed), (&Author::Harness, false));
        assert_eq!(open[0].ask.say(value), "no: The config names it.");
    }

    #[test]
    fn what_cannot_be_undone_waits_and_nothing_else_does() {
        let (_dir, cx) = cx();
        let done = held(Ask.run(
            &json!({"question": "Drop it?", "recommended": "yes", "undoable": false, "stops": "tables"}),
            &cx,
        ));
        assert!(say_all(&done.shown).starts_with("Asked."));
        let now = cx.journal.now();
        assert_eq!((now.asks.len(), now.state.word()), (1, "idle"));
        cx.journal
            .take(&answer(&now.asks[0].id, json!({"answer": "no"})))
            .unwrap();
        assert_eq!(cx.journal.unanswered().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn when_nothing_can_go_on_the_call_waits_and_a_stop_ends_it() {
        let (_dir, cx) = cx();
        let input = json!({"question": "Now?", "recommended": "yes", "undoable": false});
        let (mut grew, asking) = (cx.journal.follow(), cx.clone());
        let input2 = input.clone();
        let call = tokio::spawn(async move { Ask.run(&input2, &asking).await });
        while cx.journal.now().asks.is_empty() {
            grew.changed().await.unwrap();
        }
        let ask = cx.journal.now().asks[0].id.clone();
        cx.journal
            .take(&answer(&ask, json!({"answer": "go"})))
            .unwrap();
        let done = call.await.unwrap();
        assert_eq!(say_all(&done.shown), "The user answered: go");
        assert!(cx.journal.unanswered().is_empty(), "the call has it");
        let asking = cx.clone();
        let call = tokio::spawn(async move { Ask.run(&input, &asking).await });
        while cx.journal.now().asks.is_empty() {
            grew.changed().await.unwrap();
        }
        cx.cancel.cancel();
        assert_eq!(call.await.unwrap().how, RunEnd::Stopped);
        assert_eq!(cx.journal.now().asks, vec![]);
    }
}
