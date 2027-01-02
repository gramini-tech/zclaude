use serde_json::json;

use super::event::{Content, Event as Told, Kind, Outcome, RunFinished};
use super::patch::{applied, between};
use super::screen::Screen;
use super::tell::Teller;
use crate::session::event::Event;
use crate::session::live::{Delta, DeltaOf};

mod edits;
mod led;
/// What was told of each recorded log, for the page's own reader of the stream.
mod recorded;
mod speed;

fn read(lines: &str) -> Vec<Event> {
    let events = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    events.collect()
}

/// A session with something of every sort: a permission, a question that nothing waits for, a
/// member, a rewind, and an event of a newer version.
fn log() -> Vec<Event> {
    read(include_str!("tests/session.jsonl"))
}

/// `events` told in pieces of `size`.
fn told(events: &[Event], size: usize) -> Vec<Told> {
    let mut teller = Teller::of(&"s".into());
    let mut out = Vec::new();
    for piece in events.chunks(size) {
        for event in piece {
            let upto = usize::try_from(event.seq).unwrap();
            teller.event(event, &|| events[..upto].to_vec());
        }
        out.extend(teller.take());
    }
    out
}

fn screen(told: impl IntoIterator<Item = Told>) -> Screen {
    let mut screen = Screen::default();
    for one in told {
        let what = format!("{one:?}");
        let taken = screen.take(one);
        assert!(taken.is_ok(), "{taken:?} at {what}");
    }
    screen
}

fn words(screen: &Screen, id: &str) -> String {
    match screen
        .message(id)
        .and_then(|message| message.content.clone())
    {
        Some(Content::Words(words)) => words,
        other => panic!("{id} holds {other:?}"),
    }
}

#[test]
fn a_log_told_in_any_pieces_keeps_the_rules_and_gives_the_same_screen() {
    let events = log();
    let whole = screen(told(&events, events.len()));
    for size in 1..events.len() {
        let pieces = screen(told(&events, size));
        assert_eq!(pieces.messages(), whole.messages(), "in pieces of {size}");
        assert_eq!(pieces.state(), whole.state(), "in pieces of {size}");
    }
    assert_eq!(words(&whole, "r1"), "I build it.");
    assert_eq!(words(&whole, "s.6"), "built\na.rs: new file, +3 -0\nexit 2");
    let state = whole.state();
    assert_eq!(state["set"]["mode"], "plan");
    assert_eq!(state["now"]["asks"], serde_json::json!([]), "it has ended");
    let (_, before) = events.split_last().unwrap();
    let before = screen(told(before, before.len()));
    assert_eq!(
        before.state()["now"]["asks"][0]["id"],
        "a2",
        "its answer was taken back"
    );
}

#[test]
fn a_viewer_that_comes_at_any_event_sees_what_the_others_see() {
    let stream = told(&log(), 1);
    let whole = screen(stream.clone());
    for at in 1..=stream.len() {
        let (before, after) = stream.split_at(at);
        let later = screen(before.to_vec()).again(0);
        let later = screen(later.into_iter().chain(after.to_vec()));
        assert_eq!(later.messages(), whole.messages(), "from {at}");
        assert_eq!(later.state(), whole.state(), "from {at}");
    }
}

/// Of a long session the events before the last ones are not told.
#[test]
fn a_reader_that_begins_late_is_told_what_the_others_see_of_it() {
    for events in [log(), read(include_str!("tests/back.jsonl"))] {
        let whole = screen(told(&events, 1));
        for from in 0..events.len() {
            let mut teller = Teller::of(&"s".into());
            let upto = |event: &Event| {
                let upto = usize::try_from(event.seq).unwrap();
                events[..upto].to_vec()
            };
            let (past, rest) = events.split_at(from);
            for event in past {
                teller.past(event, &|| upto(event));
            }
            teller.begins();
            for event in rest {
                teller.event(event, &|| upto(event));
            }
            let mine = screen(teller.take());
            let seen = |of: &Screen| of.again(events[from].seq - 1)[1].clone();
            assert_eq!(seen(&mine).is, seen(&whole).is, "from {from}");
            assert_eq!(mine.state(), whole.state(), "from {from}");
        }
    }
}

/// While nobody was there, one more event happened.
#[test]
fn a_viewer_that_was_cut_off_at_any_event_goes_on_to_the_same() {
    let events = log();
    let whole = screen(told(&events, 1));
    for at in 1..events.len() {
        let mut mine = screen(told(&events[..at], 1));
        let (now, all) = (told(&events[..=at], 1), told(&events, 1));
        let rest = all[now.len()..].iter().cloned();
        mine.is_opened_again();
        let after = events[at - 1].seq - 1;
        for one in screen(now).again(after).into_iter().chain(rest) {
            mine.take(one).unwrap();
        }
        assert_eq!(mine.messages(), whole.messages(), "cut at {at}");
        assert_eq!(mine.state(), whole.state(), "cut at {at}");
    }
}

#[test]
fn a_run_ends_with_every_open_question_and_how_to_answer_it() {
    let ends = told(&log(), 1).into_iter().filter_map(|one| match one.is {
        Kind::RunFinished(RunFinished { outcome, .. }) => outcome,
        _ => None,
    });
    let ends: Vec<Outcome> = ends.collect();
    let Some(Outcome::Interrupt { interrupts }) = ends.get(1) else {
        panic!("{ends:?}");
    };
    let [one] = &interrupts[..] else {
        panic!("{interrupts:?}");
    };
    assert_eq!((one.id.as_str(), one.reason.as_str()), ("a1", "permission"));
    assert!(one.expires_at.is_none());
    let schema = json!(one.response_schema);
    assert_eq!(schema["oneOf"][0]["properties"]["allow"]["const"], 0);
    assert!(ends.contains(&Outcome::Cancelled), "it was stopped");
}

#[test]
fn words_on_their_way_are_the_message_unless_it_became_another_one() {
    let events = log();
    let delta = |of: DeltaOf| Delta {
        item: "r1".into(),
        of,
    };
    let tell = |words: &[DeltaOf]| {
        let mut teller = Teller::of(&"s".into());
        events[..2].iter().for_each(|e| teller.event(e, &Vec::new));
        for of in words {
            teller.word(&delta(of.clone()));
        }
        let mut out = teller.take();
        teller.event(&events[2], &Vec::new);
        out.extend(teller.take());
        screen(out)
    };
    let think = || DeltaOf::Thinking("Make,".into());
    let text = |words: &str| DeltaOf::Text(words.into());
    let good = tell(&[think(), text("\n\nI bu"), text("ild")]);
    assert_eq!(good.messages(), tell(&[]).messages());
    let thought = DeltaOf::Thinking("Make, then.".into());
    let whole = tell(&[thought, text("I build it.")]);
    assert_eq!(whole.messages(), tell(&[]).messages());

    let again = DeltaOf::Again("cut off".into());
    let twice = tell(&[text("I b"), again, text("I bui")]);
    let is_void = |id: &str| {
        let metadata = twice.message(id).unwrap().metadata.clone();
        json!(metadata)["cdeck"]["void"] == true
    };
    let marks = json!(twice.message("r1").unwrap().metadata);
    assert_eq!(marks["cdeck"]["why"], "cut off");
    assert!(is_void("r1") && !is_void("r1~2"));
    assert_eq!(words(&twice, "r1~2"), "I build it.");
    let calls = &twice.message("r1~2").unwrap().tool_calls;
    assert_eq!(calls[0].function.arguments, r#"{"command":"make"}"#);
}

#[test]
fn the_rules_refuse_what_the_standard_calls_fatal() {
    let stream = told(&log(), 1);
    let refuses = |of: &dyn Fn(&Kind) -> bool| {
        let mut screen = Screen::default();
        let left = stream.iter().filter(|one| !of(&one.is));
        left.cloned().try_for_each(|one| screen.take(one)).is_err()
    };
    assert!(!refuses(&|_| false));
    assert!(refuses(&|is| matches!(is, Kind::RunStarted(_))));
    assert!(refuses(&|is| matches!(is, Kind::TextMessageStart { .. })));
    assert!(refuses(&|is| matches!(is, Kind::ToolCallEnd { .. })));
    assert!(refuses(&|is| matches!(is, Kind::ReasoningEnd { .. })));
    assert!(refuses(&|is| matches!(is, Kind::SubagentFinished { .. })));
}

#[test]
fn a_patch_makes_the_one_value_of_the_other() {
    let values = [
        json!({}),
        json!({ "a/b": [1, 2, 3], "c~": { "d": null } }),
        json!({ "a/b": [1, 4], "c~": { "e": true } }),
        json!({ "a/b": [1, 4, { "f": [] }, 5] }),
        json!([[1], "x"]),
    ];
    for before in &values {
        for after in &values {
            let patch = between("", before, after);
            assert_eq!(patch.is_empty(), before == after);
            assert_eq!(applied(before, &patch).as_ref(), Ok(after));
        }
    }
    let gone = serde_json::from_value(json!([{ "op": "remove", "path": "/x" }])).unwrap();
    let gone: Vec<super::patch::Operation> = gone;
    assert!(applied(&json!({}), &gone).is_err());
}
