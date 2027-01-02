use std::path::Path;

use serde_json::{Value, json};

use super::screen;
use crate::agui::event::{Event as Told, Kind};
use crate::agui::tell::Teller;
use crate::session::event::{Body, Event};
use crate::session::live::Delta;

/// Set to write down what is told now instead of comparing with it.
const RECORD: &str = "CDECK_RECORD_AGUI";

/// The sessions that the page's tests are told, each a log beside this file. In the last one stand
/// also words on their way.
const LOGS: [&str; 7] = ["session", "kinds", "start", "talk", "back", "forms", "live"];

/// What a viewer is given: an event, or words of one that comes later.
enum Given {
    Event(Box<Event>),
    Word(Delta),
}

fn given(log: &str) -> Vec<Given> {
    let given = log.lines().map(|line| {
        let event = serde_json::from_str(line).map(Box::new).map(Given::Event);
        event.or_else(|_| serde_json::from_str(line).map(Given::Word))
    });
    given.collect::<Result<_, _>>().unwrap()
}

/// What is told of each line of the log, with the number of the last event by then.
fn told_by_line(log: &str) -> Vec<(u64, Vec<Told>)> {
    let mut teller = Teller::of(&"s1".into());
    let mut events = Vec::new();
    let told = given(log).into_iter().map(|given| {
        match given {
            Given::Event(event) => {
                events.push(Event::clone(&event));
                teller.event(&event, &|| events.clone());
            }
            Given::Word(word) => teller.word(&word),
        }
        (teller.seq(), teller.take())
    });
    told.collect()
}

/// A line for every line of the log with what was told of it, then one with the screen that all
/// of it gives.
fn told_of(log: &str) -> String {
    let told = told_by_line(log);
    let lines = told
        .iter()
        .map(|(seq, told)| json!({ "seq": seq, "told": told }));
    let mut lines: Vec<Value> = lines.collect();
    let shown = screen(told.into_iter().flat_map(|(_, told)| told));
    lines.push(json!({ "messages": shown.messages(), "state": shown.state() }));
    let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
    lines.join("\n") + "\n"
}

/// The page reads the same stream by a reader of its own (`assets/app/agui.js`). Its tests read
/// these records and have to come to the same messages and the same state.
#[test]
fn what_the_page_is_tested_with_is_what_a_session_is_told_as() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agui/tests");
    for name in LOGS {
        let log = std::fs::read_to_string(folder.join(format!("{name}.jsonl"))).unwrap();
        for given in given(&log) {
            let Given::Event(event) = given else { continue };
            let Body::Other(unknown) = &event.body else {
                continue;
            };
            let kind = unknown["event"].as_str().unwrap();
            assert!(["sung", "dreamt"].contains(&kind), "{name}: {event:?}");
        }
        let path = folder.join(format!("{name}.told.jsonl"));
        let now = told_of(&log);
        if std::env::var_os(RECORD).is_some() {
            std::fs::write(&path, now).unwrap();
        } else {
            let then = std::fs::read_to_string(&path).unwrap().replace('\r', "");
            assert!(
                now == then,
                "{name} is told otherwise: record it with {RECORD}=1"
            );
        }
    }
}

#[test]
fn a_call_is_told_as_it_is_written_and_counts_as_it_became() {
    let told = told_by_line(include_str!("live.jsonl"));
    let all: Vec<Told> = told.into_iter().flat_map(|(_, told)| told).collect();
    let args = |call: &str| {
        let args = all.iter().filter_map(|one| match &one.is {
            Kind::ToolCallArgs {
                tool_call_id,
                delta,
            } if tool_call_id == call => Some(delta.as_str()),
            _ => None,
        });
        args.collect::<Vec<_>>()
    };
    assert_eq!(args("c1"), [r#"{"path":"#, r#" "tides.rs"}"#]);
    assert_eq!(args("c3"), [r#"{"start": [{"na"#]);
    assert_eq!(args("c3~2"), [r#"{"start":"tests"}"#], "after the cut");
    assert_eq!(
        args("c4~2"),
        [r#"{"old":"a","new":"b"}"#],
        "it became another"
    );

    let shown = screen(all.clone());
    let is_void = |call: &str| {
        let caller = shown.caller(call).unwrap();
        let call = caller.tool_calls.iter().find(|one| one.id == call).unwrap();
        crate::agui::screen::is_void(call.metadata.as_ref())
    };
    for void in ["c3", "c4", "c5", "c6"] {
        assert!(is_void(void), "{void}");
    }
    for good in ["c1", "c2", "c3~2", "c4~2"] {
        assert!(!is_void(good), "{good}");
    }
    let results = shown.messages().iter().filter_map(|one| {
        let is_void = crate::agui::screen::is_void(one.metadata.as_ref());
        one.tool_call_id.clone().filter(|_| !is_void)
    });
    assert_eq!(results.collect::<Vec<_>>(), ["c1", "c2", "c3~2", "c4~2"]);
}

#[test]
fn a_run_says_what_it_used_what_it_was_at_and_how_its_members_ended() {
    let told = told_by_line(include_str!("live.jsonl"));
    let all: Vec<Told> = told.into_iter().flat_map(|(_, told)| told).collect();
    let ends = all.iter().filter_map(|one| match &one.is {
        Kind::RunFinished(end) => Some((None, &end.usage)),
        Kind::RunError { code, usage, .. } => Some((code.as_deref(), usage)),
        _ => None,
    });
    let ends: Vec<_> = ends.map(|(code, usage)| json!([code, usage])).collect();
    let first = json!(["later", [
        { "model": "m-large", "inputTokens": 2010, "outputTokens": 100, "cachedInputTokens": 1900 },
        { "model": "m-small", "inputTokens": 12, "outputTokens": 3, "cacheWriteInputTokens": 7 },
    ]]);
    let second = json!([null, [{ "model": "m-large", "inputTokens": 1, "outputTokens": 2 }]]);
    assert_eq!(ends, [json!([null, []]), first, second]);

    let parts = all.iter().filter_map(|one| {
        let told = json!(one);
        let kind = told["type"].as_str()?;
        (kind.starts_with("STEP") || kind.starts_with("SUBAGENT")).then_some(told)
    });
    let parts: Vec<Value> = parts.collect();
    let all_of = |kind: &str| parts.iter().filter(|one| one["type"] == kind).count();
    // It goes on in the second run.
    assert_eq!((all_of("STEP_STARTED"), all_of("STEP_FINISHED")), (2, 2));
    assert_eq!(parts[0]["stepName"], "sort the tides");
    let of = |kind: &str| parts.iter().find(|one| one["type"] == kind).unwrap();
    assert_eq!(of("SUBAGENT_STARTED")["parentToolCallId"], "c3~2");
    assert_eq!(of("SUBAGENT_FINISHED")["result"], "I wrote four.");
}

#[test]
fn a_viewer_that_comes_while_something_is_written_sees_what_the_others_see() {
    let told = told_by_line(include_str!("live.jsonl"));
    let all: Vec<Told> = told.into_iter().flat_map(|(_, told)| told).collect();
    let whole = screen(all.clone());
    for at in 1..=all.len() {
        let (before, after) = all.split_at(at);
        let later = screen(before.to_vec()).again(0);
        let later = screen(later.into_iter().chain(after.to_vec()));
        assert_eq!(later.messages(), whole.messages(), "from {at}");
        assert_eq!(later.state(), whole.state(), "from {at}");
    }
}
