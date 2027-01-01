//! A session whose worker ends without getting anywhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::json;

use super::{STARTS, Sessions};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::{Author, Body, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::log::{self, Writer, testkit::opened};

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_worker_gets_nowhere_three_times_is_given_up_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let mut log = Writer::open(&home, opened("s")).unwrap();
    let said = json!({ "event": "said", "id": "i1", "by": { "is": "owner", "at": "page" },
        "content": [{ "kind": "text", "text": "Start" }] });
    log.append(serde_json::from_value::<Body>(said).unwrap())
        .unwrap();
    drop(log);
    let starts = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&starts);
    let sessions = Arc::new(Sessions::new(
        home.clone(),
        Env::from_pairs([]),
        "key".into(),
        Box::new(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(()) })
        }),
        Box::new(|_| {}),
    ));
    let say = json!({ "id": "o1", "do": "say", "content": [{ "kind": "text", "text": "Go" }] });
    let by = Author::Owner { at: "page".into() };
    let id: SessionId = "s".into();
    let order = sessions.order(&id, by, serde_json::from_value(say).unwrap());
    assert!(order.await.is_err(), "whoever waits hears of it");
    assert_eq!(starts.load(Ordering::Relaxed), STARTS);
    let log = log::read(&home, &id, 0).unwrap();
    let last = log.last().map(|event| &event.body);
    assert!(
        matches!(last, Some(Body::Ended { how: TurnEnd::Failed(why), .. }) if why.what.contains("three times")),
        "{last:?}"
    );
}
