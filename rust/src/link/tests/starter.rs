//! A session that a main agent elsewhere started: what it cannot decide goes to that one as well,
//! which decides what it could decide for itself, and files that go along with words.

use std::time::Duration;

use serde_json::{Value, json};

use super::machines::{Joined, QUICK, bring_in, is_up, two};
use crate::model::testkit::{Answer, http_server};
use crate::router::sessions::letters;
use crate::router::tests::deck_contract::{is, reply};
use crate::session::block::{Block, Ref};
use crate::session::pile::{Piles, keep_file};

/// It asks which clock to use, then wants to write outside its folder, and is done.
fn asking() -> String {
    let (url, _) = http_server(|request| {
        let has = |text: &str| request.body.contains(text);
        let call = |id: &str, name: &str, input: &Value| {
            reply(
                &json!({"type":"tool_use","id":id,"name":name,"input":{}}),
                &json!({"type":"input_json_delta","partial_json":input.to_string()}),
                "tool_use",
            )
        };
        let text = if has("touch ../made") {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":"It is made."}),
                "end_turn",
            )
        } else if has("answered: UTC") {
            let run = json!({"run": "touch ../made", "outside": "it belongs there"});
            call("c2", "shell", &run)
        } else {
            let question = json!({"question": "Which clock?", "options": ["UTC", "local"],
                "recommended": "local", "undoable": false, "stops": "all"});
            call("c1", "ask", &question)
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

/// What came of a call that has to work.
async fn says(at: &Joined, session: &str, asked: Value) -> String {
    let (status, said) = at.fleet_tool(session, asked).await;
    assert_eq!(status, 200, "{said}");
    said["said"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_started_session_asks_its_starter_decides_too_and_nobody_else() {
    let (a, b) = tokio::join!(
        Joined::new(true),
        Joined::with(asking(), (true, QUICK), &[])
    );
    bring_in(&a, &b).await;
    let there = b.id();
    a.machine.open("t1", "native").await;
    a.machine.open("t2", "native").await;
    a.sees(&there, |row| row["is"]["api"].is_u64()).await;
    let start = json!({ "start": { "outcome": "It is made.", "evidence": "it is there",
        "brief": "Make it.", "needs": { "machine": there, "memory_gb": 0 } } });
    says(&a, "t1", start).await;

    let asked = a.hears_within("t1", 1).await;
    let new = asked[0].0["session"].as_str().unwrap().to_owned();
    let to = format!("{there}/{new}");
    a.knows(&there, &new).await;
    let events = b.machine.read(&new, 0, is("asked")).await;
    let ask = events.last().unwrap()["id"].as_str().unwrap().to_owned();
    for says in [
        "the user sees",
        "Which clock?",
        "It would choose: local",
        &ask,
    ] {
        let heard = asked[0].1.replace("The user", "the user");
        assert!(heard.contains(says), "{says:?} is not in {heard}");
    }
    let tell = |more: Value| {
        let mut tell = json!({ "to": to });
        tell.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!({ "tell": tell })
    };
    let utc = json!({ "question": ask, "text": "utc" });
    let said = says(&a, "t2", tell(utc.clone())).await;
    assert!(said.contains("only who started it"), "{said}");
    let said = says(&a, "t1", tell(utc.clone())).await;
    assert!(said.contains("has it"), "{said}");
    let events = b.machine.read(&new, 0, is("answered")).await;
    let answered = events.last().unwrap();
    assert_eq!(answered["value"], json!({ "answer": "UTC" }));
    assert_eq!(
        (&answered["by"]["is"], &answered["by"]["session"]),
        (&json!("peer"), &json!("t1"))
    );
    let said = says(&a, "t1", tell(utc)).await;
    assert!(said.contains("answered already"), "{said}");

    // Leave is given in the words of the question, and for nothing else.
    let asked = a.hears_within("t1", 2).await;
    let leave = "Run outside the fence: touch ../made";
    assert!(asked[1].1.contains(leave), "{asked:?}");
    let seq = answered["seq"].as_u64().unwrap();
    let events = b.machine.read(&new, seq, is("asked")).await;
    let ask = events.last().unwrap()["id"].as_str().unwrap();
    for (more, why) in [
        (json!({ "text": "Yes." }), "give it in `allow`"),
        (
            json!({ "allow": "Run outside the fence: rm ../made" }),
            "not what it asks",
        ),
    ] {
        let mut more = more;
        more["question"] = json!(ask);
        let said = says(&a, "t1", tell(more)).await;
        assert!(said.contains(why), "{said}");
    }
    let (status, said) = a.fleet_tool("t1", tell(json!({ "allow": leave }))).await;
    assert_eq!(status, 400, "{said}");
    let given = tell(json!({ "question": ask, "allow": leave }));
    let said = says(&a, "t2", given.clone()).await;
    assert!(said.contains("only who started it"), "{said}");
    says(&a, "t1", given).await;
    let end = a.hears_within("t1", 3).await;
    assert!(end[2].1.ends_with("It is made."), "{end:?}");
    let events = b.machine.read(&new, 0, is("opened")).await;
    let cwd = std::path::Path::new(events[0]["cwd"].as_str().unwrap()).to_owned();
    assert!(cwd.parent().unwrap().join("made").exists());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        a.hears_within("t1", 3).await.len(),
        3,
        "each was asked once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_goes_along_is_one_of_the_reader_s_own_also_when_its_machine_was_away() {
    let (a, b) = two(false).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    a.machine.open("t1", "native").await;
    a.machine.open("t3", "native").await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;
    let text = "one\ntwo\n".repeat(700_000);
    let path = a.machine.work().join("list.txt");
    std::fs::write(&path, &text).unwrap();
    let piles = Piles::of(&a.home.sessions().join("t1"));
    let (pile, len) = keep_file(&piles, &path).unwrap();
    std::fs::write(&path, "changed since").unwrap();
    let path = path.to_string_lossy().into_owned();
    let file = Block::File {
        file: Ref::File { path, line: None },
        pile,
        len,
    };

    a.relay.cut().await;
    a.sees(&there, |row| row["up"] == false).await;
    let tell = json!({ "tell": { "to": [format!("{there}/t2"), "t3"], "files": [file, file] } });
    says(&a, "t1", tell).await;
    a.relay.mend().await;
    for (at, session) in [(&b, "t2"), (&a, "t3")] {
        let until = std::time::Instant::now() + Duration::from_secs(15);
        while at.said_by("peer", session).is_empty() {
            assert!(std::time::Instant::now() < until, "{session} has nothing");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let said = &at.said_by("peer", session)[0]["content"];
        let paths: Vec<&str> = [1, 2]
            .map(|n| said[n]["file"]["path"].as_str().unwrap())
            .to_vec();
        assert_ne!(paths[0], paths[1]);
        for path in paths {
            let within = at.home.sessions().join(session).join("given");
            assert!(std::path::Path::new(path).starts_with(within), "{path}");
            assert!(path.ends_with("list.txt"), "{path}");
            assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        }
    }
    while !letters::all(&a.home).is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
