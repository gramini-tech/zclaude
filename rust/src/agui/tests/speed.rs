//! A long session is told in a moment.

use std::time::Instant;

use super::{read, screen, told};

const TURNS: u64 = 20_000;

/// One turn of five events, the first of them numbered `seq`.
fn turn(n: u64) -> String {
    let seq = n * 5 + 2;
    let line =
        |at: u64, rest: String| format!("{{\"seq\":{},\"at_ms\":{},{rest}}}\n", seq + at, seq + at);
    let text = "It reads the file, changes two lines and runs the tests again.";
    [
        format!(r#""event":"said","id":"i{n}","by":{{"is":"owner","at":"page"}},"content":[{{"kind":"text","text":"{text}"}}]"#),
        format!(r#""event":"replied","id":"r{n}","upto":{seq},"stop":"calls","parts":[{{"type":"text","text":"{text}"}},{{"type":"tool_use","id":"c{n}","name":"run","input":{{"command":"./build"}}}}]"#),
        format!(r#""event":"ran","call":"c{n}","how":"ok","shown":[{{"kind":"text","text":"{text}"}}]"#),
        format!(r#""event":"replied","id":"e{n}","upto":{seq},"stop":"done","parts":[{{"type":"text","text":"{text}"}}]"#),
        format!(r#""event":"ended","said":["i{n}"],"how":"done""#),
    ]
    .into_iter()
    .zip(0..)
    .map(|(rest, at)| line(at, rest))
    .collect()
}

#[test]
#[ignore = "speed: run with --release -- --ignored"]
fn a_hundred_thousand_events_are_told_in_under_300_ms() {
    let first = include_str!("session.jsonl").lines().next().unwrap();
    let turns: String = (0..TURNS).map(turn).collect();
    let events = read(&format!("{first}\n{turns}"));
    assert_eq!(events.len(), 100_001);
    let begun = Instant::now();
    let told = told(&events, 1000);
    let telling = begun.elapsed();
    let begun = Instant::now();
    let shown = screen(told).messages().len();
    crate::model::cli::out(&format!(
        "told in {telling:?}, {shown} messages on a screen in {:?}",
        begun.elapsed()
    ));
    assert!(telling.as_millis() < 300, "{telling:?}");
}
