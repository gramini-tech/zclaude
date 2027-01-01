//! Main agents on two machines: what they write arrives once, also after one was away, an answer
//! comes back by itself, and one starts another where the work fits.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::machines::{Joined, is_up, two};
#[cfg(unix)]
use crate::harness::testkit::program;
use crate::router::sessions::letters;
use crate::router::tests::deck_contract::TOKEN;

impl Joined {
    fn ticket(&self, session: &str) -> String {
        let sessions = self.router_arc().sessions.clone().unwrap();
        sessions.ticket(&session.into())
    }

    /// What the worker of `session` hears when its model calls the tool.
    pub(super) async fn fleet_tool(&self, session: &str, asked: Value) -> (u16, Value) {
        let path = format!("sessions/{session}/fleet");
        let ticket = self.ticket(session);
        self.machine.call("POST", &path, &ticket, &asked).await
    }

    /// Everything that `who` has said to `session` so far.
    pub(super) fn said_by(&self, who: &str, session: &str) -> Vec<Value> {
        let log = crate::session::log::read(&self.home, &session.into(), 0).unwrap();
        let events = log.iter().map(|event| serde_json::to_value(event).unwrap());
        let said = events.filter(|e| e["event"] == "said" && e["by"]["is"] == who);
        said.collect()
    }

    /// What main agents have said to `session` so far, each as (who, words).
    fn heard(&self, session: &str) -> Vec<(Value, String)> {
        let by_peer = self.said_by("peer", session).into_iter();
        by_peer
            .map(|e| {
                let blocks = e["content"].as_array().unwrap().iter();
                let words = blocks.map(|block| block["text"].as_str().unwrap());
                (e["by"].clone(), words.collect::<Vec<_>>().join("\n"))
            })
            .collect()
    }

    pub(super) async fn hears_within(&self, session: &str, count: usize) -> Vec<(Value, String)> {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let heard = self.heard(session);
            if heard.len() >= count {
                return heard;
            }
            assert!(Instant::now() < until, "{session} has heard {heard:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The row of `session` in what this machine knows of `at`.
    pub(super) async fn knows(&self, at: &str, session: &str) {
        let has = |row: &Value| {
            let teams = row["is"]["teams"].as_array().cloned().unwrap_or_default();
            row["is"]["api"].is_u64() && teams.iter().any(|one| one["opened"]["id"] == session)
        };
        self.sees(at, has).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_asked_of_a_main_agent_elsewhere_is_answered_once_and_ends_there() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    a.machine.open("t1", "native").await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;

    let to = [format!("{there}/t2")];
    let tell = json!({ "tell": { "to": to, "text": "How many are there?", "reply": true } });
    let (status, said) = a.fleet_tool("t1", tell).await;
    assert_eq!(status, 200, "{said}");
    let said = said["said"].as_str().unwrap();
    assert!(
        said.contains("/t2 has it.") && said.contains("by itself"),
        "{said}"
    );
    let asked = b.hears_within("t2", 1).await;
    assert_eq!(asked[0].0["machine"], json!(a.id()));
    assert_eq!(asked[0].0["reply"], true);
    assert!(asked[0].1.contains("not the user's"), "{asked:?}");
    assert!(asked[0].1.ends_with("How many are there?"), "{asked:?}");

    let answer = a.hears_within("t1", 1).await;
    assert_eq!(answer[0].0["session"], "t2");
    assert_eq!(answer[0].0["machine"], json!(there));
    assert!(
        answer[0]
            .1
            .contains("whom you asked, answers. It has answered."),
        "{answer:?}"
    );
    assert!(answer[0].1.ends_with("It holds a file."), "{answer:?}");
    // The one that asked goes on with it, and that is not answered again.
    let ended = |event: &Value| event["event"] == "ended";
    a.machine.read("t1", 0, ended).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((a.heard("t1").len(), b.heard("t2").len()), (1, 1));
    for one in [&a, &b] {
        assert_eq!(letters::all(&one.home), [], "nothing is left on the way");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_is_away_gets_what_was_written_when_it_is_back_and_once() {
    let (a, b) = two(false).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    a.machine.open("t1", "native").await;
    b.machine.open("t2", "native").await;
    a.knows(&there, "t2").await;
    a.relay.cut().await;
    a.sees(&there, |row| row["up"] == false).await;

    let tell = json!({ "tell": { "to": format!("{there}/t2"), "text": "The port is 8080." } });
    let (_, said) = a.fleet_tool("t1", tell).await;
    let said = said["said"].as_str().unwrap();
    assert!(
        said.contains("does not have it yet") && said.contains("goes out by itself"),
        "{said}"
    );
    assert_eq!((letters::all(&a.home).len(), b.heard("t2").len()), (1, 0));
    a.relay.mend().await;
    let heard = b.hears_within("t2", 1).await;
    assert!(heard[0].1.contains("asks for no answer"), "{heard:?}");
    let until = Instant::now() + Duration::from_secs(5);
    while !letters::all(&a.home).is_empty() {
        assert!(Instant::now() < until, "it is still to go");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.heard("t2").len(), 1);
    assert!(a.heard("t1").is_empty(), "nobody asked for an answer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_main_agent_starts_another_where_the_work_fits_and_hears_what_came_of_it() {
    let (a, b) = two(true).await;
    let (here, there) = (a.id(), b.id());
    a.machine.open("t1", "native").await;
    let mode = json!({ "do": "set", "values": { "mode": "edits" } });
    a.machine.order("t1", "o1", mode).await;
    for id in [&here, &there] {
        a.sees(id, |row| row["is"]["api"].is_u64()).await;
    }
    let start = |needs: Value| {
        json!({ "start": { "outcome": "The files are counted.", "evidence": "`./count` prints how many.",
            "brief": "There is one folder.", "needs": needs } })
    };
    let (status, said) = a
        .fleet_tool("t1", start(json!({ "gpu_gb": 1_000_000 })))
        .await;
    assert_eq!(status, 409, "{said}");
    assert!(
        said["error"]
            .as_str()
            .unwrap()
            .starts_with("No machine has what is needed."),
        "{said}"
    );

    let needs = json!({ "machine": there, "memory_gb": 0 });
    let (status, said) = a.fleet_tool("t1", start(needs.clone())).await;
    assert_eq!(status, 200, "{said}");
    let said = said["said"].as_str().unwrap();
    assert!(
        said.contains("has the work, in ") && said.contains("the-files-are-counted-"),
        "{said}"
    );
    let row = a
        .sees(&there, |row| {
            row["is"]["teams"][0]["opened"]["begun"].is_object()
        })
        .await;
    let opened = &row["is"]["teams"][0]["opened"];
    assert_eq!(opened["begun"]["by"]["session"], "t1");
    assert_eq!(opened["begun"]["by"]["machine"], json!(here));
    assert_eq!(opened["begun"]["needs"], needs);
    assert_eq!(opened["parent"], Value::Null, "it is nobody's child");
    assert_eq!(
        row["is"]["teams"][0]["now"]["title"],
        "The files are counted."
    );
    let new = opened["id"].as_str().unwrap();
    let work = b.hears_within(new, 1).await;
    for says in [
        "is your work",
        "Outcome: The files are counted.\nEvidence: `./count`",
        "There is one folder.",
    ] {
        assert!(work[0].1.contains(says), "{says:?} is not in {work:?}");
    }
    let set = |event: &Value| event["event"] == "set" && event["values"]["mode"] == "edits";
    b.machine.read(new, 0, set).await;
    let answer = a.hears_within("t1", 1).await;
    assert_eq!(answer[0].0["session"], new);

    // On this machine it goes the same way, and files go along on both.
    let mine = a.machine.work();
    std::fs::create_dir_all(mine.join("data")).unwrap();
    std::fs::write(mine.join("data/list"), "one\ntwo\n".repeat(400_000)).unwrap();
    for at in [&there, &here] {
        let mut start = start(json!({ "machine": at, "memory_gb": 0 }));
        start["start"]["files"] = json!(["data"]);
        let (status, said) = a.fleet_tool("t1", start).await;
        assert_eq!(status, 200, "{said}");
        let said = said["said"].as_str().unwrap();
        assert!(said.contains("Your file went along (3.1 MB)."), "{said}");
        let folder = said.split(", in ").nth(1).unwrap().split(" on ").next();
        let came = std::fs::read(format!("{}/data/list", folder.unwrap())).unwrap();
        assert_eq!(came, std::fs::read(mine.join("data/list")).unwrap());
    }
    let heard = a.hears_within("t1", 3).await;
    assert!(heard.iter().any(|(by, _)| by["machine"] == json!(here)));

    let (_, machines) = a.fleet_tool("t1", json!({ "machines": {} })).await;
    let others = machines["others"].as_object().unwrap();
    assert!(
        others.len() == 1 && machines["here"].is_string(),
        "{machines}"
    );
    let (_, who) = a.fleet_tool("t1", json!({ "who": {} })).await;
    let who = who["said"].as_str().unwrap();
    assert!(
        who.contains(": this machine; ") && who.contains(": up; "),
        "{who}"
    );
    assert!(who.contains("started by "), "{who}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_writes_in_the_name_of_another_or_to_who_is_not_there() {
    let (a, _b) = two(true).await;
    a.machine.open("t1", "native").await;
    a.machine.open("t2", "native").await;
    a.knows(&a.id(), "t2").await;
    let tell = |to: &str, text: &str| json!({ "tell": { "to": [to], "text": text } });
    let path = "sessions/t1/fleet";
    for token in [TOKEN.to_owned(), a.ticket("t2")] {
        let (status, said) = a
            .machine
            .call("POST", path, &token, &tell("t2", "hi"))
            .await;
        assert_eq!(status, 401, "{said}");
    }
    for (asked, why) in [
        (tell("nobody/t2", "hi"), "no main agent"),
        (tell("t1", "hi"), "That is you"),
        (tell("t2", " "), "nothing in it"),
        (json!({ "tell": { "text": "hi" } }), "Name in `to`"),
        (json!({ "stop": {} }), "unknown variant"),
        (
            json!({ "start": { "outcome": " ", "evidence": "e", "brief": "b" } }),
            "`outcome` is empty",
        ),
        (
            json!({ "start": { "outcome": "o", "evidence": "e", "needs": { "gpus": 2 } } }),
            "unknown field",
        ),
    ] {
        let (status, said) = a.fleet_tool("t1", asked).await;
        assert_eq!(status, 400, "{said}");
        assert!(said["error"].as_str().unwrap().contains(why), "{said}");
    }
    assert_eq!(a.heard("t2").len(), 0);
}

/// Another harness keeps the words of its sessions in a record of its own.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_of_a_session_whose_words_lie_in_another_record_comes_whole() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    a.machine.open("t1", "native").await;
    program(b.machine.dir.path(), &b.machine.work(), "t2");
    b.machine.open("t2", "claude-code").await;
    a.knows(&there, "t2").await;
    let tell = json!({ "tell": { "to": format!("{there}/t2"), "text": "early", "reply": true } });
    let (status, said) = a.fleet_tool("t1", tell).await;
    assert_eq!(status, 200, "{said}");
    let asked = b.machine.read("t2", 0, |e| e["event"] == "asked").await;
    let order = json!({ "id": "o", "at": "page", "do": "answer",
        "ask": asked.last().unwrap()["id"], "value": { "allow": 0 } });
    let (status, why) = b
        .machine
        .call("POST", "sessions/t2/orders", TOKEN, &order)
        .await;
    assert_eq!(status, 200, "{why}");
    let answer = a.hears_within("t1", 1).await.remove(0).1;
    assert!(answer.ends_with("one file"), "{answer}");
    assert!(answer.contains("It has answered."), "{answer}");
    assert!(
        !answer.contains("Its log shows"),
        "its log holds neither: {answer}"
    );
}
