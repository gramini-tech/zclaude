//! The ranker end to end on a scratch home: a quota reading filed by the production writer
//! wakes it through the file watcher, and the window's reset wakes it through its timer.

use std::time::Duration;

use serde_json::Value;

use super::*;

/// The T2 (opus) deadline of `work` in a ranking event (`None`: nothing running).
fn deadline(event: &Value) -> Option<u64> {
    event
        .pointer("/tiers/T2")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|r| r["name"] == "work"))
        .and_then(|row| row["deadline"].as_u64())
}

/// The next ranking event that satisfies `want`, within `limit`.
async fn next(
    events: &mut tokio::sync::broadcast::Receiver<Value>,
    limit: Duration,
    want: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(limit, async {
        loop {
            let event = events.recv().await.unwrap();
            if event["kind"] == "ranking" && want(&event) {
                return event;
            }
        }
    })
    .await
    .expect("no such ranking event in time")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reading_and_a_reset_each_re_rank_without_a_poll() {
    let dir = tempfile::tempdir().unwrap();
    let base = crate::model::spelling::real(dir.path()).unwrap();
    let home = Home::at(base.join(".cdeck"));
    let config = home.root().join("profiles/work/home");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(base.join(".claude")).unwrap();
    std::fs::write(
        config.join(".claude.json"),
        r#"{"oauthAccount":{"accountUuid":"a-1","organizationUuid":"o-1"}}"#,
    )
    .unwrap();
    std::fs::write(
        config.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"t","subscriptionType":"pro"}}"#,
    )
    .unwrap();
    std::fs::write(
        home.registry(),
        serde_json::json!({ "version": 1, "profiles": { "work": {
            "provider": "anthropic", "dir": config.to_string_lossy(),
            "account": { "accountUuid": "a-1", "organizationUuid": "o-1" },
            "share": { "config": false, "history": false } } } })
        .to_string(),
    )
    .unwrap();
    let base_text = base.to_string_lossy().into_owned();
    let env = Env::from_pairs([("HOME", base_text.as_str()), ("CDECK_NO_KEYCHAIN", "1")]);
    let machine = Arc::new(Machine::new(
        home.clone(),
        env.clone(),
        std::path::PathBuf::from("/"),
    ));
    let router = Arc::new(Router::new("zcr_test".into(), "http://127.0.0.1:9"));
    let mut events = router.control.events.subscribe();
    let wake = Arc::clone(&router.rerank);
    let following =
        crate::accounts::follow::start(home.clone(), &env, Box::new(move || wake.notify_one()));
    assert!(following.is_some(), "the platform watches files");
    tokio::spawn(run(
        Arc::clone(&router),
        Arc::clone(&machine),
        home.clone(),
        true,
    ));

    let first = next(&mut events, Duration::from_secs(5), |_| true).await;
    assert_eq!(deadline(&first), None, "nothing running: a reserve");
    assert_eq!(first["nextEvent"], Value::Null, "no timer without an event");

    // The watcher is live once its first pass is done.
    std::thread::sleep(crate::accounts::follow::RESTART * 2);
    // A reading through the router's own path: half the window used, resetting in two seconds.
    let resets_s = crate::model::time::now_ms().unsigned_abs() / 1000 + 2;
    let mut headers = http::HeaderMap::new();
    headers.insert(
        crate::providers::anthropic::FIVE_HOUR,
        "0.5".parse().unwrap(),
    );
    headers.insert(
        crate::providers::anthropic::RESET,
        resets_s.to_string().parse().unwrap(),
    );
    crate::router::attempt::Logins::observe(
        &*machine,
        Some("work"),
        crate::providers::ProviderId::Anthropic,
        &headers,
    );
    let running = next(&mut events, Duration::from_secs(3), |e| {
        deadline(e).is_some()
    })
    .await;
    assert_eq!(
        deadline(&running),
        Some(resets_s * 1000),
        "the window's room lapses at its reset"
    );
    assert_eq!(
        running["nextEvent"],
        resets_s * 1000,
        "a timer set for the reset"
    );

    // Nothing else changes: only the timer can tell the ranker the window reset.
    let reset = next(&mut events, Duration::from_secs(4), |e| {
        deadline(e).is_none()
    })
    .await;
    assert!(
        reset["at"].as_u64().unwrap() >= resets_s * 1000,
        "re-ranked once the reset passed"
    );
    assert_eq!(reset["nextEvent"], Value::Null);
    // The kill switch written behind the API's back moves no ranking, and is still announced.
    std::fs::write(home.off_marker(), "{}").unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while events.recv().await.unwrap()["kind"] != "files" {}
    })
    .await
    .expect("a state file written outside the API is announced");
    let state_ranking = router.routing.lock().unwrap().snapshot.standing.clone();
    assert_eq!(
        state_ranking["accounts"][0]["name"], "work",
        "the stored state is the announced one"
    );
}
