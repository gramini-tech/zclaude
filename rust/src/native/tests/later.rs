//! Wakes in the loop: said once when they are due, and without a model until then.

use super::*;
use crate::session::event::WakeResult;

fn later(input: Value) -> Says {
    Says::Call("later", input)
}

fn results(rig: &Rig) -> Vec<(String, WakeResult)> {
    let bodies = rig.bodies().into_iter();
    bodies
        .filter_map(|b| match b {
            Body::Woke { later, result, .. } => Some((later.to_string(), result)),
            _ => None,
        })
        .collect()
}

/// Wait until as many wakes as this have ended.
async fn woken(rig: &Rig, wanted: usize) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while results(rig).len() < wanted {
        assert!(std::time::Instant::now() < until, "{:#?}", rig.bodies());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rig.quiet(0).await;
}

async fn appears(rig: &Rig, name: &str) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !rig.work.join(name).exists() {
        assert!(std::time::Instant::now() < until, "{:#?}", rig.bodies());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// As if it was asked for long ago.
fn overdue(id: &str, minutes: u64) -> Body {
    Body::Later(Later {
        id: id.into(),
        due_ms: wake::now_ms() - minutes * 60_000,
        prompt: format!("look at {id}"),
        check: None,
        every_ms: None,
        again: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_comes_once_with_its_words_and_each_ends_in_a_result() {
    let mut rig = Rig::new(vec![
        later(json!({ "seconds": 1, "prompt": "look at the build" })),
        Says::Words("I'll check back."),
        Says::Call("shell", json!({ "run": "echo seen >> seen.txt" })),
        later(json!({ "seconds": 1, "prompt": "once more" })),
        Says::Words("still building"),
        Says::Words("nothing new"),
    ]);
    rig.say("watch the build").await;
    assert_eq!(rig.requests().len(), 2, "the promise is kept by the wake");
    woken(&rig, 2).await;
    let words = rig.last_words();
    assert!(words.contains("The wake w1 that you set has come:\\nlook at the build"));
    assert!(words.contains("The wake w2 that you set has come:\\nonce more"));
    assert_eq!(
        results(&rig),
        [
            ("w1".to_owned(), WakeResult::Progress),
            ("w2".to_owned(), WakeResult::Nothing)
        ]
    );
    let seen = rig.requests().len();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(rig.requests().len(), seen, "nothing wakes it again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_that_only_looked_is_asked_once_for_a_check() {
    let look = || Says::Call("look", json!({ "ops": [{ "list": { "path": "." } }] }));
    let wait = || later(json!({ "seconds": 1, "prompt": "look at the build" }));
    let mut rig = Rig::new(vec![
        wait(),
        Says::Words("I'll check back."),
        look(),
        wait(),
        // No command can tell: it is set as it is, and is not asked about again.
        wait(),
        Says::Words("still building"),
        look(),
        wait(),
        Says::Words("still building"),
        look(),
        Says::Words("built"),
    ]);
    rig.say("watch the build").await;
    woken(&rig, 3).await;
    let is_refused = |said: &&String| said.contains("Not set: in this turn");
    assert_eq!(rig.results().iter().filter(is_refused).count(), 1);
    assert_eq!(rig.requests().len(), 11);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_asks_no_model_until_it_succeeds() {
    let mut rig = Rig::new(vec![]);
    let runs = "echo run >> runs; test -e ready && echo it is there";
    rig.journal
        .append(Body::Later(Later {
            id: "w1".into(),
            due_ms: wake::now_ms(),
            prompt: "deploy it".into(),
            check: Some(runs.into()),
            every_ms: Some(100),
            again: None,
        }))
        .unwrap();
    rig.restart_after(vec![]);
    let count = |rig: &Rig| {
        let text = std::fs::read_to_string(rig.work.join("runs")).unwrap_or_default();
        text.lines().count()
    };
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while count(&rig) < 3 {
        assert!(std::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(rig.requests(), Vec::<String>::new());
    assert_eq!(rig.journal.unanswered(), vec![]);
    std::fs::write(rig.work.join("ready"), "").unwrap();
    woken(&rig, 1).await;
    let words = rig.last_words();
    assert!(words.contains("has succeeded:\\ndeploy it"), "{words}");
    assert!(words.contains("it is there"));
    assert!(!words.contains("background"), "{words}");
    let piles = std::fs::read_dir(rig.home.sessions().join("s/piles")).unwrap();
    let numbered = piles.flatten().filter(|p| {
        let name = p.file_name();
        name.to_str().is_some_and(|n| n.parse::<u64>().is_ok())
    });
    assert_eq!(numbered.count(), 1, "of checks that failed nothing is kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_missed_comes_late_and_all_at_once() {
    let mut rig = Rig::new(vec![]);
    rig.restart_after(vec![overdue("w1", 10), overdue("w2", 5)]);
    woken(&rig, 2).await;
    assert_eq!(rig.requests().len(), 1, "one turn for both");
    let words = rig.last_words();
    assert!(
        words.contains("w1 that you set has come, 10 min late:\\nlook at w1"),
        "{words}"
    );
    assert!(words.contains("w2 that you set has come, 5 min late"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_calls_wakes_off_and_so_does_the_model() {
    let set = json!({ "seconds": 600, "prompt": "p" });
    let mut rig = Rig::new(vec![
        later(set.clone()),
        later(set.clone()),
        later(json!({ "drop": "w9" })),
        later(json!({ "drop": "w1" })),
        Says::Words("set"),
        later(json!({ "seconds": 0, "prompt": "p" })),
        later(json!({ "seconds": 1, "prompt": "p", "check": "true" })),
    ]);
    rig.say("go").await;
    assert_eq!(rig.journal.laters().len(), 1);
    let words = rig.last_words();
    assert!(
        words.contains("There is no wake \\\"w9\\\". Set are w1, w2."),
        "{words}"
    );
    rig.order(What::Stop).unwrap();
    assert_eq!(rig.journal.laters(), vec![]);
    rig.say("and now").await;
    let words = rig.last_words();
    assert!(words.contains("The user stopped the work, and with it the wakes to come: w2."));
    assert!(words.contains("between 1 and 604800"));
    assert!(words.contains("every 5 seconds at most"));
    let dropped = |id: &str| (id.to_owned(), WakeResult::Dropped);
    assert_eq!(results(&rig), [dropped("w1"), dropped("w2")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_failed_leaves_its_wake_blocked() {
    let mut rig = Rig::new(vec![Says::TooLong, Says::TooLong, Says::TooLong]);
    rig.journal.append(overdue("w1", 0)).unwrap();
    rig.restart_after(vec![]);
    woken(&rig, 1).await;
    assert_eq!(results(&rig), [("w1".to_owned(), WakeResult::Blocked)]);
}

/// Room that far off ends the turn.
const LONG: u64 = 600_000;

#[tokio::test(flavor = "multi_thread")]
async fn work_that_no_account_had_room_for_goes_on_by_itself_and_only_once() {
    let mut rig = Rig::new(vec![
        Says::Full(LONG),
        Says::Full(LONG),
        Says::Call("look", json!({ "ops": [{ "list": { "path": "." } }] })),
        Says::Words("the work is done"),
    ]);
    rig.say("do the work").await;
    let ends = |rig: &Rig| -> Vec<TurnEnd> {
        let bodies = rig.bodies().into_iter();
        bodies
            .filter_map(|b| match b {
                Body::Ended { how, .. } => Some(how),
                _ => None,
            })
            .collect()
    };
    let TurnEnd::Failed(fault) = ends(&rig).remove(0) else {
        panic!("{:?}", ends(&rig));
    };
    assert!(fault.next.contains("goes on by itself at "), "{fault:?}");
    // The time comes, twice.
    for (id, results) in [("room2", 2), ("room4", 4)] {
        rig.journal.append(overdue(id, 0)).unwrap();
        rig.restart_after(vec![]);
        woken(&rig, results).await;
    }
    assert_eq!(ends(&rig).last(), Some(&TurnEnd::Done));
    let wakes = rig.journal.events().unwrap();
    let tells = wakes.iter().filter(|e| {
        matches!(&e.body, Body::Later(l) if l.prompt.contains("An account may have room again"))
    });
    assert_eq!(tells.count(), 2, "once for each time that nobody had room");
    assert_eq!(
        results(&rig),
        [
            ("room1".to_owned(), WakeResult::Dropped),
            ("room2".to_owned(), WakeResult::Nothing),
            ("room3".to_owned(), WakeResult::Dropped),
            ("room4".to_owned(), WakeResult::Done)
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_for_room_ends_with_the_next_turn_that_had_it() {
    let mut rig = Rig::new(vec![Says::Full(LONG), Says::Words("here it is")]);
    rig.say("do the work").await;
    assert!(rig.journal.is_waiting_for_a_wake());
    rig.say("now?").await;
    assert_eq!(results(&rig), [("room1".to_owned(), WakeResult::Dropped)]);
    assert!(!rig.journal.is_waiting_for_a_wake());
}

#[tokio::test(flavor = "multi_thread")]
async fn going_back_does_not_start_a_wake_that_is_long_over() {
    let mut rig = Rig::new(vec![]);
    rig.journal.append(overdue("w0", 0)).unwrap();
    // It is said after this prompt, so going back to it brings the wake in again.
    let order = Order {
        id: "p".into(),
        by: Author::Owner { at: "test".into() },
        what: What::Say {
            content: vec![Block::text("first")],
        },
    };
    rig.journal.take(&order).unwrap();
    rig.restart_after(vec![]);
    woken(&rig, 1).await;
    let to = rig.seq_of("first");
    rig.order(What::Rewind { to }).unwrap();
    assert_eq!(rig.journal.laters(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_called_off_while_its_check_runs_does_not_come() {
    let rig = Rig::new(vec![]);
    rig.journal
        .append(Body::Later(Later {
            id: "w1".into(),
            due_ms: wake::now_ms(),
            prompt: "deploy it".into(),
            check: Some("touch begun; until test -e ready; do sleep 0.02; done; touch over".into()),
            every_ms: Some(100),
            again: None,
        }))
        .unwrap();
    appears(&rig, "begun").await;
    rig.journal
        .append(Body::Woke {
            later: "w1".into(),
            late_ms: 0,
            result: WakeResult::Dropped,
        })
        .unwrap();
    std::fs::write(rig.work.join("ready"), "").unwrap();
    appears(&rig, "over").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.requests(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_that_going_back_sets_again_comes() {
    let mut rig = Rig::new(vec![Says::Words("noted")]);
    let due_ms = wake::now_ms() + 2_000;
    rig.journal
        .append(Body::Later(Later {
            id: "w1".into(),
            due_ms,
            prompt: "deploy it".into(),
            check: None,
            every_ms: None,
            again: None,
        }))
        .unwrap();
    rig.say("never mind the wake").await;
    let to = rig.seq_of("never mind the wake");
    rig.journal
        .append(Body::Woke {
            later: "w1".into(),
            late_ms: 0,
            result: WakeResult::Dropped,
        })
        .unwrap();
    // The loop finds that there is nothing to wait for.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        wake::now_ms() < due_ms,
        "this machine is too slow for the test"
    );
    rig.order(What::Rewind { to }).unwrap();
    woken(&rig, 2).await;
    assert!(rig.requests().last().unwrap().contains("deploy it"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_ends_with_its_session() {
    let mut rig = Rig::new(vec![]);
    rig.journal
        .append(Body::Later(Later {
            id: "w1".into(),
            due_ms: wake::now_ms(),
            prompt: "deploy it".into(),
            check: Some("touch begun; sleep 50".into()),
            every_ms: None,
            again: None,
        }))
        .unwrap();
    appears(&rig, "begun").await;
    let began = std::time::Instant::now();
    rig.restart_after(vec![]);
    assert!(began.elapsed() < Duration::from_secs(20), "its log is free");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_with_a_rhythm_comes_again_by_itself_until_it_is_dropped() {
    let mut rig = Rig::new(vec![Says::Words("looked")]);
    let set = json!({ "every": "10s", "prompt": "/look at the build" });
    let until_ms = wake::now_ms() + 60_000;
    let first = Later {
        id: "w1".into(),
        due_ms: wake::now_ms(),
        prompt: set["prompt"].as_str().unwrap().to_owned(),
        check: None,
        every_ms: None,
        again: Some(crate::session::event::Again {
            every: "10s".to_owned(),
            until_ms,
        }),
    };
    rig.journal.append(Body::Later(first)).unwrap();
    rig.restart_after(vec![]);
    woken(&rig, 1).await;
    let words = rig.last_words();
    assert!(words.contains("has come (every 10s, again at "), "{words}");
    assert!(words.contains("/look at the build"), "{words}");
    let next = rig.journal.laters();
    assert_eq!(next.len(), 1);
    assert_eq!((next[0].id.as_str(), next[0].series()), ("w1.2", "w1"));
    assert!(next[0].due_ms > wake::now_ms() && next[0].due_ms <= until_ms);
}
