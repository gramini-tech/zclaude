//! What a reader of a session hears, and in which order.

use std::time::Duration;

use serde_json::json;

use super::{Piece, Sessions};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::Body;
use crate::session::ids::SessionId;
use crate::session::log::{Writer, testkit::opened};
use crate::session::worker::Feed;

#[tokio::test(flavor = "multi_thread")]
async fn words_that_come_after_their_reply_are_not_said_again() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let id: SessionId = "s".into();
    let mut log = Writer::open(&home, opened("s")).unwrap();
    let nobody = Box::new(|_, _| -> futures_util::future::BoxFuture<'static, _> {
        Box::pin(async { Ok(()) })
    });
    let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
    let sessions = std::sync::Arc::new(Sessions::new(
        home.clone(),
        env,
        "k".to_owned(),
        nobody,
        Box::new(|_| {}),
    ));
    let mut following = sessions.hear(&id, 1, Duration::from_millis(50)).unwrap();
    let reply = json!({ "event": "replied", "id": "r1", "upto": 1, "stop": "done",
        "parts": [{ "type": "text", "text": "Hello" }] });
    log.append(serde_json::from_value::<Body>(reply).unwrap())
        .unwrap();
    // The log has the whole reply before the daemon is told of its last words.
    let word = |item: &str| json!({ "item": item, "text": "Hello" });
    let feed = json!({ "seq": 2, "live": [word("r1"), word("r2")] });
    sessions.feed(&id, serde_json::from_value::<Feed>(feed).unwrap());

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
