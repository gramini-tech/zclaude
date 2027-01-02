//! A browser of the browser deck that rings while it is closed.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::browser::deck_with;
use super::told::{let_in, model};
use crate::fleet::entries::Kind;
use crate::model::testkit::{Answer, http_server};
use crate::model::time::now_ms;
use crate::phone::push::tests::Browser;
use crate::phone::rings;
use crate::phone::turns::Wish;
use crate::router::tests::deck_contract::is;

const NOBODY: Value = Value::Null;
/// So much later the person is at no screen any more, and the question has waited long enough.
const LATER_MS: i64 = 120_000;

async fn until(what: &str, is_so: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(10);
    while !is_so() {
        assert!(Instant::now() < limit, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_rings_a_closed_browser_once_and_a_dead_address_is_forgotten() {
    let (relay, at, code) = deck_with(model()).await;
    let (mut page, key, _) = let_in(&relay, &at, &code).await;
    let (_, signed) = page.call("GET", "browsers/rings", &NOBODY).await;
    let (_, again) = page.call("GET", "browsers/rings", &NOBODY).await;
    assert!(
        signed["key"].as_str().unwrap().len() == 87 && signed == again,
        "one key for the fleet: {signed} {again}"
    );
    let inside = json!({ "endpoint": "https://10.0.0.1/x", "keys": { "p256dh": "", "auth": "" } });
    let (status, said) = page.call("POST", "browsers/rings", &inside).await;
    assert_eq!(
        status, 400,
        "nothing is made to call into the network: {said}"
    );

    let (url, seen) = http_server(|seen| {
        let is_dead = seen.target == "/dead";
        Answer::status(if is_dead { 410 } else { 201 }, "")
    });
    let took = || {
        let all = seen.lock().unwrap();
        all.iter().map(|one| one.target.clone()).collect::<Vec<_>>()
    };
    let (links, router) = (at.links(), at.machine.router());
    let to = |path: &str| {
        let at = Browser::new().at(&format!("{url}/{path}"));
        rings::new(at, Wish::default(), None)
    };
    let on = links.rings_from_now(router, &key, (to("x"), None)).await;
    let is_on = json!({ "finished": false, "quiet": null, "fault": null });
    assert_eq!(on.unwrap(), is_on);
    assert_eq!(took(), ["/x"], "a first notice");
    let (_, all) = page.call("GET", "browsers", &NOBODY).await;
    assert_eq!(all["browsers"][0]["rings"], is_on);
    until("the one that leads has looked", || {
        json!(links.rings_of(&key))["told"].is_array()
    })
    .await;

    at.machine.open("t2", "native").await;
    let say = json!({ "id": "o1", "at": "browser", "text": "Read the dates" });
    assert_eq!(at.writes("t2", say).await.0, 200);
    at.machine.read("t2", 0, is("asked")).await;
    let waits = |row: &Value| row["is"]["teams"][0]["now"]["state"] == "waiting";
    at.sees(&at.id(), waits).await;
    let round = async || {
        let later = now_ms() + LATER_MS;
        links.round(router, links.bells(), later).await;
    };
    round().await;
    until("it rings", || took().len() == 2).await;
    round().await;
    let told = json!(links.rings_of(&key))["told"].clone();
    assert_eq!(told.as_array().unwrap().len(), 1, "{told}");

    // The address of a browser that gave it up, as another machine has written it down.
    let mut dead = json!(to("dead"));
    dead["told"] = json!([]);
    at.write(Kind::Push.of(&key), dead);
    until("it is the address of now", || {
        json!(links.rings_of(&key))["endpoint"] == format!("{url}/dead")
    })
    .await;
    round().await;
    until("the dead address is forgotten", || {
        links.rings_of(&key).is_none()
    })
    .await;
    assert_eq!(took(), ["/x", "/x", "/dead"], "and nothing was told twice");
}
