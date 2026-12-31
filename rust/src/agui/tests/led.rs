//! One run out of a session's stream, as a program is told it that leads the session.

use serde_json::{Value, json};

use super::{log, screen, told};
use crate::agui::event::{Event as Told, Kind, RunFinished};
use crate::agui::input::{Input, background};
use crate::agui::led::{Asked, Led};
use crate::agui::screen::Screen;

fn events(all: &Value) -> Vec<Told> {
    serde_json::from_value(all.clone()).unwrap()
}

fn asked(said: &[&str], waits: &[&str]) -> Asked {
    let names = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    Asked {
        thread: "theirs".into(),
        run: "one".into(),
        said: names(said),
        waits: names(waits),
        left_out: Vec::new(),
    }
}

/// How many runs `told` holds, all of them under the names that the program gave.
fn runs(told: &[Told]) -> usize {
    let begun = told.iter().filter_map(|one| match &one.is {
        Kind::RunStarted(run) => Some((&run.thread_id, &run.run_id)),
        _ => None,
    });
    let ended = told.iter().filter_map(|one| match &one.is {
        Kind::RunFinished(RunFinished {
            thread_id, run_id, ..
        }) => Some((thread_id, run_id)),
        _ => None,
    });
    let names = ("theirs".to_owned(), "one".to_owned());
    begun
        .clone()
        .chain(ended)
        .for_each(|run| assert_eq!(run, (&names.0, &names.1)));
    begun.count()
}

#[test]
fn a_program_is_told_one_whole_run_wherever_it_comes_in() {
    let all = log();
    for at in 1..=all.len() {
        let mut led = Led::of(asked(&[], &[]), screen(told(&all[..at], 1)), 0);
        let stream = told(&all, 1);
        let mut out = led.take(Vec::new());
        out.extend(led.take(stream[told(&all[..at], 1).len()..].to_vec()));
        assert_eq!(runs(&out), 1, "from {at}");
        assert!(led.is_over(), "from {at}");
        assert!(screen(out).end().is_some(), "from {at}");
        assert_eq!(led.take(told(&all, 1)), [], "nothing comes after it");
    }
}

#[test]
fn a_run_goes_on_until_the_agent_has_read_what_was_said_in_it() {
    let started = |run: &str| json!({ "type": "RUN_STARTED", "threadId": "s", "runId": run });
    let ended = |run: &str| json!({ "type": "RUN_FINISHED", "threadId": "s", "runId": run });
    let helper = || json!({ "type": "SUBAGENT_STARTED", "subagentRunId": "k", "name": "k" });
    let paused = || json!({ "type": "SUBAGENT_FINISHED", "subagentRunId": "k", "outcome": { "type": "suspended" } });
    let held = |held: Value| json!({ "type": "STATE_SNAPSHOT", "snapshot": { "held": held } });
    let first = json!([
        started("s.1"),
        held(json!(["m1"])),
        helper(),
        paused(),
        ended("s.1")
    ]);
    let second = json!([
        started("s.2"),
        helper(),
        held(json!([])),
        paused(),
        ended("s.2")
    ]);

    let mut led = Led::of(asked(&["m1"], &[]), Screen::default(), 0);
    let mut out = led.take(events(&first));
    assert!(!led.is_over(), "m1 was not read");
    out.extend(led.take(events(&second)));
    assert!(led.is_over());
    assert_eq!(runs(&out), 1);
    assert!(screen(out).end().is_some());

    let mut other = Led::of(asked(&["m0"], &[]), Screen::default(), 0);
    let out = other.take(events(&first));
    assert!(other.is_over(), "nobody waits for m1 here");
    assert!(screen(out).end().is_some());

    // A question on which all stands still has to be answered before anything is read.
    let mut first = first;
    first[4]["outcome"] =
        json!({ "type": "interrupt", "interrupts": [{ "id": "a", "reason": "question" }] });
    let mut led = Led::of(asked(&["m1"], &[]), Screen::default(), 0);
    led.take(events(&first));
    assert!(led.is_over());
}

#[test]
fn nothing_is_told_before_the_session_has_taken_what_it_was_sent() {
    let all = log();
    let stream = told(&all, 1);
    let begins = |waits: &[&str]| {
        let mut led = Led::of(asked(&[], waits), Screen::default(), 0);
        let is_silent = |one: &&Told| led.take(vec![(*one).clone()]).is_empty();
        let silent = stream.iter().take_while(is_silent).count();
        let last = stream.get(silent).and_then(|one| one.metadata.clone());
        json!(last)["cdeck"]["seq"].as_u64()
    };
    assert_eq!(begins(&["i1"]), Some(2), "the words are there");
    let mut led = Led::of(asked(&[], &["a1"]), Screen::default(), 0);
    let until = stream
        .iter()
        .position(|one| !led.take(vec![one.clone()]).is_empty());
    let answer = json!(stream[until.unwrap()]);
    assert_eq!(answer["patch"][0]["value"]["value"], json!({ "allow": 0 }));
    let mut led = Led::of(asked(&[], &["none"]), Screen::default(), 0);
    assert_eq!(led.take(stream), []);
}

#[test]
fn what_is_new_in_a_request_is_what_the_person_said_last() {
    let message = |id: &str, role: &str| json!({ "id": id, "role": role, "content": id });
    let input = json!({
        "threadId": "t", "runId": "r", "state": {}, "forwardedProps": { "a": 1 }, "newer": true,
        "messages": [message("m1", "user"), message("r1", "assistant"), message("m2", "user"),
            message("m3", "user"),
            { "id": "a", "role": "activity", "activityType": "x", "content": {} }],
        "context": [{ "description": "Place", "value": "the lab" }],
        "resume": [{ "interruptId": "a1", "status": "cancelled" }],
    });
    let input: Input = serde_json::from_value(input).unwrap();
    let news = |known: &[&str]| -> Vec<String> {
        let news = input.news(|id| known.contains(&id)).into_iter();
        news.map(|message| message.id.clone()).collect()
    };
    assert_eq!(news(&[]), ["m2", "m3"]);
    assert_eq!(news(&["m1", "m2"]), ["m3"]);
    assert_eq!(news(&["m1", "m2", "m3"]), [""; 0]);
    assert_eq!(background(&input.context).unwrap(), "Place: the lab");
    assert!(
        input.resume[0].order(None).is_none(),
        "it is no question here"
    );
}
