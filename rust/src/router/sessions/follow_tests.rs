//! What a reader of a session hears, and in which order.

use std::time::Duration;

use futures_util::StreamExt as _;
use serde_json::{Value, json};

use super::Sessions;
use super::following::Piece;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::Body;
use crate::session::ids::SessionId;
use crate::session::log::{Writer, testkit::opened};
use crate::session::wired::packed;
use crate::wire::made::Fed;

/// The daemon's sessions with their folder under `dir`, and nobody to work on them.
fn sessions_in(dir: &std::path::Path) -> std::sync::Arc<Sessions> {
    let nobody = Box::new(|_, _| -> futures_util::future::BoxFuture<'static, _> {
        Box::pin(async { Ok(()) })
    });
    let env = Env::from_pairs([("HOME", dir.to_str().unwrap())]);
    let key = "k".to_owned();
    let sessions = Sessions::new(Home::at(dir), env, key, nobody, Box::new(|_| {}));
    std::sync::Arc::new(sessions)
}

#[tokio::test(flavor = "multi_thread")]
async fn words_that_come_after_their_reply_are_not_said_again() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let id: SessionId = "s".into();
    let mut log = Writer::open(&home, opened("s")).unwrap();
    let sessions = sessions_in(dir.path());
    let mut following = sessions.hear(&id, 1, Duration::from_millis(50)).unwrap();
    let reply = json!({ "event": "replied", "id": "r1", "upto": 1, "stop": "done",
        "parts": [{ "type": "text", "text": "Hello" }] });
    log.append(serde_json::from_value::<Body>(reply).unwrap())
        .unwrap();
    // The log has the whole reply before the daemon is told of its last words.
    let word = |item: &str| json!({ "item": item, "text": "Hello" });
    let fed = Fed {
        seq: 2,
        live: vec![packed(&word("r1")), packed(&word("r2"))],
        ..Fed::default()
    };
    sessions.feed(&id, fed);

    let Some(Piece::Events(lines)) = following.next().await else {
        panic!("the reply comes first")
    };
    assert_eq!(lines.len(), 1);
    let Some(Piece::Word(word)) = following.next().await else {
        panic!("the next reply's words come")
    };
    assert_eq!(word.item.0, "r2", "r1 was given whole");
    assert!(matches!(following.next().await, Some(Piece::Quiet)));
}

#[tokio::test(flavor = "multi_thread")]
async fn words_that_come_close_together_are_one_piece() {
    let dir = tempfile::tempdir().unwrap();
    let id: SessionId = "s".into();
    Writer::open(&Home::at(dir.path()), opened("s")).unwrap();
    let sessions = sessions_in(dir.path());
    let mut following = sessions.hear(&id, 1, Duration::from_millis(50)).unwrap();
    let call = |more: &str| json!({ "item": "r1", "input": { "call": "c1", "more": more } });
    let words = [
        json!({ "item": "r1", "text": "I " }),
        json!({ "item": "r1", "text": "look" }),
        json!({ "item": "r1", "call": { "id": "c1", "name": "look" } }),
        call("{\"a\":"),
        call("1}"),
    ];
    let fed = Fed {
        live: words.iter().map(packed).collect(),
        ..Fed::default()
    };
    sessions.feed(&id, fed);
    let mut pieces = Vec::new();
    while let Some(Piece::Word(word)) = following.next().await {
        pieces.push(json!(word));
    }
    let whole = json!({ "item": "r1", "text": "I look" });
    assert_eq!(pieces, [whole, words[2].clone(), call("{\"a\":1}")]);
}

/// The AG-UI events of one piece of a stream, each with the number before it.
fn told(piece: &[u8]) -> Vec<(u64, Value)> {
    let lines = std::str::from_utf8(piece).unwrap().split_terminator("\n\n");
    let one = |line: &str| {
        let (id, data) = line.strip_prefix("id: ")?.split_once("\ndata: ")?;
        Some((id.parse().ok()?, serde_json::from_str(data).ok()?))
    };
    lines.map(|line| one(line).unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_front_end_is_told_where_a_session_stands_and_then_what_happens() {
    let dir = tempfile::tempdir().unwrap();
    let id: SessionId = "s".into();
    let mut log = Writer::open(&Home::at(dir.path()), opened("s")).unwrap();
    let mut said = |id: &str, text: &str| {
        let body = json!({ "event": "said", "id": id, "by": { "is": "owner", "at": "page" },
            "content": [{ "kind": "text", "text": text }] });
        log.append(serde_json::from_value::<Body>(body).unwrap())
            .unwrap();
    };
    said("i1", "first");
    said("i2", "second");
    let sessions = sessions_in(dir.path());
    let mut stream = Box::pin(sessions.view(&id, 2, None).await.unwrap());

    let first = told(&stream.next().await.unwrap());
    let kinds: Vec<&str> = first
        .iter()
        .map(|(_, e)| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["RUN_STARTED", "MESSAGES_SNAPSHOT", "STATE_SNAPSHOT"]
    );
    let messages = &first[1].1;
    assert_eq!(messages["messages"].as_array().unwrap().len(), 1);
    assert_eq!(messages["messages"][0]["id"], "i2");
    assert_eq!(messages["metadata"]["cdeck"]["before"], 2);

    said("i3", "third");
    let fed = Fed {
        seq: 4,
        ..Fed::default()
    };
    sessions.feed(&id, fed);
    let next = told(&stream.next().await.unwrap());
    assert_eq!(next[0].1["delta"][0]["path"], "/held/-", "{next:?}");
    assert_eq!(next[1].1["messageId"], "i3");
    assert!(next.iter().all(|(seq, _)| *seq == 4));
}
