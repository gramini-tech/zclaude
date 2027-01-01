//! What happens in the session meanwhile: what is told of it, and when it is over.

use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::model::cli;
use crate::native::gate::trust;
use crate::session::ask::{Ask, Stops};
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Part, RunEnd, TurnEnd};
use crate::session::ids::{AskId, ItemId};
use crate::session::reading::{Glance, Reading as _};

/// Said once where the project has something that waits for a yes.
const UNTRUSTED: &str = "The hooks, leaves, servers and notes that this project brings along do not work here: nobody has said yes to them. `--trust` says yes for this session, `cdeck open` for good.";

/// What goes to standard output meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tells {
    Words,
    Events,
    /// Nothing: its answer is told at the end.
    Nothing,
}

impl Tells {
    fn say(self, words: &str) {
        if self == Self::Words {
            cli::out(words);
        }
    }
}

#[derive(Debug, PartialEq, Clone)]
pub(super) enum End {
    Turn(TurnEnd),
    Asked(String),
    /// The session was ended under it.
    Closed,
}

/// Reads the session's events and shows them as they come.
pub(super) struct Watch {
    item: ItemId,
    tells: Tells,
    /// The words of the last reply that had any.
    pub last: String,
    /// Whether what it does is shown on standard error.
    steps: bool,
    /// What nobody has answered and a part of the work waits for.
    open: Vec<(AskId, String)>,
    /// What the session is at, by what was read here.
    now: Glance,
    /// Its turn has ended and the work goes on: a member is at it, or a wake is to come.
    pub is_between: Arc<AtomicBool>,
    has_ended: bool,
    pub end: Option<End>,
}

impl Watch {
    pub(super) fn of(item: ItemId, tells: Tells, steps: bool) -> Self {
        Self {
            item,
            tells,
            last: String::new(),
            steps,
            open: vec![],
            now: Glance::default(),
            is_between: Arc::default(),
            has_ended: false,
            end: None,
        }
    }

    /// Watch for the end of `item`, which was said since.
    pub(super) fn next(&mut self, item: ItemId) {
        self.item = item;
        self.has_ended = false;
        self.end = None;
    }

    /// What it has answered: its account of the work with what it added when it was asked about it.
    pub(super) fn answer(&self) -> String {
        self.now.account()
    }

    /// Whether to read on.
    pub(super) fn take(&mut self, value: Value) -> bool {
        // Words on their way have no number; their event brings them whole.
        if value.get("seq").is_none() {
            return true;
        }
        if self.tells == Tells::Events {
            print(&value);
        }
        let Ok(event) = serde_json::from_value::<Event>(value) else {
            return true;
        };
        self.now.take(&event);
        self.has_ended |= event.body.end_of(&self.item).is_some();
        self.hear(event.body);
        self.end = self.end.take().or_else(|| self.is_over());
        self.end.is_none()
    }

    fn hear(&mut self, body: Body) {
        match body {
            Body::Ended { how, .. } if self.has_ended && how != TurnEnd::Done => {
                self.end = Some(End::Turn(how));
            }
            Body::Replied { parts, .. } => self.reply(&parts),
            Body::Shown { blocks, .. } => self.tells.say(&say_all(&blocks)),
            // What it says in the middle of its work, such as how far it is.
            Body::Rang(word) => self.tells.say(&word.say()),
            Body::Asked(ask) => self.asked(ask),
            Body::Answered { ask, .. } => self.open.retain(|(id, _)| *id != ask),
            Body::Ran { how, shown, .. } if self.steps && how != RunEnd::Ok => warn_of(&shown),
            // Ended from elsewhere: no word of the turn's end follows.
            Body::Closed => self.end = Some(End::Closed),
            _ => {}
        }
    }

    /// The end, once nothing goes on by itself: the work is no more done with its first turn than
    /// a member's that it waits for.
    fn is_over(&self) -> Option<End> {
        if !self.has_ended || !self.now.unanswered().is_empty() {
            self.is_between.store(false, Ordering::SeqCst);
            return None;
        }
        let at_work = self.now.at_work();
        let wakes = self.now.laters().len();
        if at_work + wakes == 0 {
            let asked = self.open.last().map(|(_, title)| End::Asked(title.clone()));
            return Some(asked.unwrap_or(End::Turn(TurnEnd::Done)));
        }
        let was_between = self.is_between.swap(true, Ordering::SeqCst);
        if self.steps && !was_between {
            cli::info(&format!(
                "It goes on by itself: {at_work} at work for it, {wakes} wakes to come. Ctrl-C leaves it to that."
            ));
        }
        None
    }

    fn asked(&mut self, ask: Ask) {
        tell_untrusted(&ask);
        match ask.stops {
            Stops::Nothing => {}
            Stops::Item(_) => self.open.push((ask.id, ask.title)),
            Stops::All => self.end = Some(End::Asked(ask.title)),
        }
    }

    fn reply(&mut self, parts: &[Part]) {
        let texts = words(parts);
        for text in &texts {
            self.tells.say(text);
        }
        if !texts.is_empty() {
            self.last = texts.concat();
        }
        if self.steps {
            for call in crate::session::event::calls(parts) {
                cli::info(&step(&call.name, &call.input));
            }
        }
    }
}

fn tell_untrusted(ask: &Ask) {
    if trust::is_it(&ask.id) {
        cli::warn(UNTRUSTED);
    }
}

fn words(parts: &[Part]) -> Vec<&str> {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text { text, .. } => Some(text.as_str()),
        _ => None,
    });
    texts.collect()
}

/// An event as a line of JSON.
pub(super) fn print(event: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{event}");
    let _ = out.flush();
}

/// The last line of what a call that failed said.
fn warn_of(shown: &[Block]) {
    let text = say_all(shown);
    cli::warn(text.lines().last().unwrap_or("it failed"));
}

/// A call as one line.
fn step(name: &str, input: &Value) -> String {
    let here = std::env::current_dir().unwrap_or_default();
    format!(
        "{name} {}",
        crate::native::tools::about::summary(input, &here)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn watching(item: &str) -> Watch {
        Watch::of(item.into(), Tells::Words, false)
    }

    #[test]
    fn its_answer_is_its_account_and_what_it_added_to_it() {
        let mut watch = watching("i");
        let said = |seq: u64, text: &str| {
            json!({ "seq": seq, "at_ms": 1, "event": "replied", "id": format!("r{seq}"), "upto": 0,
                "stop": "done", "parts": [{ "type": "text", "text": text }] })
        };
        watch.take(said(1, "It says quince."));
        watch.take(
            json!({ "seq": 2, "at_ms": 1, "event": "told", "key": "account",
            "value": null, "text": "kept" }),
        );
        watch.take(said(3, "One run failed."));
        assert_eq!(watch.answer(), "It says quince.\n\nOne run failed.");
        assert_eq!(watch.last, "One run failed.");
    }

    #[test]
    fn a_session_ended_from_elsewhere_ends_the_wait() {
        let mut watch = watching("i");
        assert!(
            watch.take(json!({ "event": "closed" })),
            "words on their way"
        );
        let closed = json!({ "seq": 9, "at_ms": 1, "event": "closed" });
        assert!(!watch.take(closed));
        assert_eq!(watch.end, Some(End::Closed));
    }

    #[test]
    fn only_the_end_of_its_own_prompt_ends_it() {
        let mut watch = watching("mine");
        let ended = |seq: u64, item: &str| json!({ "seq": seq, "at_ms": 1, "event": "ended", "said": [item], "how": "done" });
        assert!(watch.take(json!({ "item": "x", "text": "wo" })));
        assert!(watch.take(ended(3, "another")));
        assert!(watch.end.is_none());
        assert!(!watch.take(ended(4, "mine")));
        assert_eq!(watch.end, Some(End::Turn(TurnEnd::Done)));
    }

    #[test]
    fn it_is_over_when_no_member_is_at_work_and_no_wake_is_to_come() {
        let event = |seq: u64, body: Value| {
            let mut event = json!({ "seq": seq, "at_ms": 1 });
            let fields = event.as_object_mut().unwrap();
            fields.extend(body.as_object().unwrap().clone());
            event
        };
        let ended = |said: &str, how: &str| json!({ "event": "ended", "said": [said], "how": how });
        let child =
            |value: Value| json!({ "event": "told", "key": "child.c", "value": value, "text": "" });
        let said =
            |id: &str, by: Value| json!({ "event": "said", "id": id, "by": by, "content": [] });
        let later = json!({ "event": "later", "id": "w1", "due_ms": 5, "prompt": "look" });
        let read = |bodies: Vec<Value>| {
            let mut watch = watching("mine");
            let events = bodies
                .into_iter()
                .zip(1..)
                .map(|(body, seq)| event(seq, body));
            let read = events.take_while(|event| watch.take(event.clone())).count();
            (read, watch.end, watch.is_between.load(Ordering::SeqCst))
        };
        let done = Some(End::Turn(TurnEnd::Done));
        let started = child(json!({ "outcome": "the parser" }));
        let answer = said("a", json!({ "is": "session", "session": "c" }));
        let both = vec![started.clone(), later.clone(), ended("mine", "done")];
        assert_eq!(read(both.clone()), (3, None, true));
        let woken = said("w1", json!({ "is": "harness" }));
        let rest = [
            woken.clone(),
            ended("w1", "done"),
            answer,
            ended("a", "done"),
        ];
        let whole = [both, rest.to_vec()].concat();
        assert_eq!(read(whole), (6, done.clone(), false));
        // A member that was ended says nothing more.
        let gone = vec![
            started,
            ended("mine", "done"),
            child(json!({ "gone": true })),
        ];
        assert_eq!(read(gone), (2, done, true));
        // Subagents of the harness's own count too.
        let helpers = |n: u64| json!({ "event": "told", "key": "helpers", "value": n, "text": "" });
        let helped = vec![helpers(1), ended("mine", "done"), helpers(0)];
        assert_eq!(read(helped), (2, Some(End::Turn(TurnEnd::Done)), true));
        let failed = vec![later, ended("mine", "done"), woken, ended("w1", "stopped")];
        let stopped = Some(End::Turn(TurnEnd::Stopped));
        assert_eq!(read(failed), (3, stopped, false));
    }

    #[test]
    fn a_question_ends_it_only_when_the_work_waits_for_the_answer() {
        let asked = |stops: Value| {
            json!({ "seq": 2, "at_ms": 1, "event": "asked", "id": "q", "from": "s", "title": "Which?",
                    "why": [], "want": { "kind": "text" }, "undoable": false, "stops": stops })
        };
        let answered = json!({ "seq": 3, "at_ms": 1, "event": "answered", "ask": "q",
                               "by": { "is": "harness" }, "value": "a", "assumed": true });
        let done =
            json!({ "seq": 4, "at_ms": 1, "event": "ended", "said": ["mine"], "how": "done" });
        let end = |events: &[&Value]| {
            let mut watch = watching("mine");
            let read = events.iter().take_while(|e| watch.take((**e).clone()));
            let read = read.count();
            (read, watch.end)
        };
        let which = || Some(End::Asked("Which?".to_owned()));
        let is_done = Some(End::Turn(TurnEnd::Done));
        let nothing = asked(serde_json::to_value(Stops::Nothing).unwrap());
        assert_eq!(end(&[&nothing, &done]), (1, is_done.clone()));
        let item = asked(serde_json::to_value(Stops::Item("i".into())).unwrap());
        assert_eq!(end(&[&item, &done]), (1, which()));
        assert_eq!(end(&[&item, &answered, &done]), (2, is_done));
        let all = asked(serde_json::to_value(Stops::All).unwrap());
        assert_eq!(end(&[&all, &done]), (0, which()));
    }
}
