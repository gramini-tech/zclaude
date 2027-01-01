//! An update puts another program where a session's worker was started from: the new one goes on.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use super::deck_contract::{Machine, is, kinds, reply};
use crate::model::testkit::{Answer, Requests, http_server};
use crate::router::sessions::testkit::began;

/// A model whose first answer takes a moment, in which the file named by `program` is replaced.
fn slow_model(program: Arc<OnceLock<PathBuf>>) -> (String, Requests) {
    http_server(move |request| {
        let text = if request.body.contains("tool_result") {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":"There it is."}),
                "end_turn",
            )
        } else {
            let old = program.get().unwrap();
            let new = old.with_extension("new");
            std::fs::copy(old, &new).unwrap();
            std::fs::rename(&new, old).unwrap();
            // The worker looks for it every 300 ms here.
            std::thread::sleep(Duration::from_secs(1));
            let input = json!({"ops":[{"list":{"path":"."}}]}).to_string();
            reply(
                &json!({"type":"tool_use","id":"c1","name":"look","input":{}}),
                &json!({"type":"input_json_delta","partial_json":input}),
                "tool_use",
            )
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_goes_on_with_the_new_program_and_does_no_step_twice() {
    let program = Arc::new(OnceLock::new());
    let (url, asked) = slow_model(Arc::clone(&program));
    let machine = Machine::with(url).await;
    program.set(machine.dir.path().join("program")).unwrap();
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "What is here?").await, 200);
    machine.read("a", 0, |e: &Value| e["event"] == "said").await;
    let first = began(&machine.sessions, &"a".into()).unwrap();
    let all = machine.read("a", 0, is("ended")).await;
    assert_ne!(began(&machine.sessions, &"a".into()), Some(first));
    assert_eq!(all.last().unwrap()["how"], "done");
    let many = |kind| kinds(&all).iter().filter(|k| **k == kind).count();
    assert_eq!((many("ran"), many("replied")), (1, 2), "{all:#?}");
    let asked = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|one| one.method == "POST")
        .count();
    assert_eq!(asked, 2, "no request was given up half way");
}
