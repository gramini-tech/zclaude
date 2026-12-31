//! What the fleet holds beside accounts: readings of their quota, keys for commands, MCP servers.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::machines::{Joined, is_up, two};
use crate::accounts::record;
use crate::model::api::Ctx;
use crate::model::lock::{Lock, Policy};
use crate::model::time::now_js;
use crate::model::usage::UsageCache;

fn reads(on: &Joined, account: &str, fetched_at: f64, pct: u32) {
    let _lock = Lock::acquire(&on.home.usage_lock(), Policy::USAGE).unwrap();
    let mut cache = UsageCache::read(&on.home.usage());
    let reading = json!({ "state": "ok", "fetchedAt": fetched_at, "weekly": { "pct": pct } });
    cache.accounts.insert(account.to_owned(), reading);
    cache.write(&on.home.usage()).unwrap();
    let router = on.router_arc();
    router.control.events.emit(json!({ "kind": "ranking" }));
}

async fn shows(on: &Joined, account: &str, pct: u32) -> Value {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let cache = UsageCache::read(&on.home.usage());
        let is = cache.accounts.get(account);
        if let Some(is) = is.filter(|is| is["weekly"]["pct"] == pct) {
            return is.clone();
        }
        assert!(Instant::now() < until, "{is:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_one_machine_read_of_an_account_the_other_has_too() {
    let (a, b) = two(true).await;
    let ctx = Ctx {
        home: &a.home,
        env: &a.links().env,
        emit: &|_| {},
    };
    let zai = json!({ "provider": "zai" });
    record::hold(&ctx, "work", zai.as_object().unwrap()).unwrap();
    a.sees(&b.id(), is_up).await;
    let now = now_js();
    reads(&a, "slot:claude", now, 9);
    reads(&a, "zai:work", now - 5_000.0, 40);
    let there = shows(&b, "zai:work", 40).await;
    assert_eq!(there["fetchedAt"].as_f64(), Some(now - 5_000.0));
    // And the other way, once that one read later.
    reads(&b, "zai:work", now, 41);
    shows(&a, "zai:work", 41).await;
    let cache = UsageCache::read(&b.home.usage());
    assert_eq!(cache.accounts.get("slot:claude"), None, "is of a alone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_and_a_server_can_be_given_the_moment_that_the_daemon_is_up() {
    let a = Joined::new(true).await;
    let key = json!({ "name": "MAPS_KEY", "value": "invented-secret" });
    let (status, said) = a.order("key", key).await;
    assert_eq!(status, 200, "{said}");
    let web = json!({ "name": "web", "url": "https://a.example/mcp" });
    assert_eq!(a.order("server", web).await.0, 200);
    let is = a.fleet(|is| is["servers"][0]["name"] == "web").await;
    assert_eq!(is["keys"], json!(["MAPS_KEY"]));
    assert!(!is.to_string().contains("invented-secret"));
    let bad = json!({ "name": "PATH", "value": "x" });
    assert_eq!(a.order("key", bad).await.0, 400);
    let gone = json!({ "name": "MAPS_KEY" });
    assert_eq!(a.order("key", gone.clone()).await.0, 200);
    assert_eq!(a.order("key", gone).await.0, 404);
    a.fleet(|is| is["keys"] == json!([])).await;
}
