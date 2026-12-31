use std::path::Path;

use serde_json::{Value, json};

use super::{read, screen};
use crate::agui::event::Event as Told;
use crate::agui::tell::Teller;
use crate::session::event::Body;

/// Set to write down what is told now instead of comparing with it.
const RECORD: &str = "CDECK_RECORD_AGUI";

/// The sessions that the page's tests are told, each a log beside this file.
const LOGS: [&str; 6] = ["session", "kinds", "start", "talk", "back", "forms"];

/// A line for every event of the log with what was told of it, then one with the screen that all
/// of it gives.
fn told_of(log: &str) -> String {
    let events = read(log);
    let mut teller = Teller::of(&"s1".into());
    let mut all: Vec<Told> = Vec::new();
    let mut lines: Vec<Value> = Vec::new();
    for (at, event) in events.iter().enumerate() {
        teller.event(event, &|| events[..=at].to_vec());
        let told = teller.take();
        lines.push(json!({ "seq": event.seq, "told": told }));
        all.extend(told);
    }
    let shown = screen(all);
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
        for event in read(&log) {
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
