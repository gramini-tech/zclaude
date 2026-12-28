//! What is not done twice, and what holds a child to its work.

use super::task::{brief, start};
use super::*;
use crate::model::kinds::Kind;
use crate::session::list::Stage;

fn shell(run: &str) -> (&'static str, Value) {
    ("shell", json!({ "run": run }))
}

fn one(call: (&'static str, Value)) -> Says {
    Says::Call(call.0, call.1)
}

/// A script in the session's folder, beside a folder for drafts.
fn script(rig: &Rig, name: &str, text: &str) {
    std::fs::create_dir_all(rig.work.join("tmp")).unwrap();
    let path = rig.work.join(name);
    std::fs::write(&path, format!("#!/bin/bash\n{text}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_that_passed_runs_again_after_a_change_or_when_it_is_asked_for_twice() {
    let edit = json!({ "changes": [{ "path": "b.txt", "create": "b\n" }], "then": "./lint.sh" });
    let mut rig = Rig::new(vec![
        one(shell("./lint.sh")),
        one(shell("./lint.sh | tail -3")),
        one(shell("./lint.sh")),
        // What follows an edit has something new to look at.
        Says::Call("edit", edit),
        one(shell("./lint.sh")),
    ]);
    script(&rig, "lint.sh", "echo ran >> tmp/runs");
    rig.say("go").await;
    let results = rig.results();
    let not_run: Vec<bool> = results.iter().map(|r| r.starts_with("Not run: ")).collect();
    let want = [false, true, false, false, true];
    assert_eq!(not_run, want, "{results:#?}");
    let runs = std::fs::read_to_string(rig.work.join("tmp/runs")).unwrap();
    assert_eq!(runs.lines().count(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn linters_of_one_reply_run_at_the_same_time() {
    let both = vec![shell("./lint-a.sh"), shell("./lint-b.sh")];
    let mut rig = Rig::new(vec![Says::Calls(both)]);
    for (own, other) in [("a", "b"), ("b", "a")] {
        let wait = format!(
            "touch tmp/{own}; for n in $(seq 100); do [ -e tmp/{other} ] && exit 0; sleep 0.05; done; exit 1"
        );
        script(&rig, &format!("lint-{own}.sh"), &wait);
    }
    rig.say("go").await;
    let ends = rig.bodies().into_iter().filter_map(|b| match b {
        Body::Ran { how, .. } => Some(how),
        _ => None,
    });
    assert_eq!(ends.collect::<Vec<_>>(), [RunEnd::Ok, RunEnd::Ok]);
}

fn shown_by(check: &str) -> Added {
    let check = How::Run(check.into());
    Added::new("the parser is fast")
        .of(Kind::Development)
        .shown_by(check)
}

/// How the check of a child's brief ended, each time that it was run.
fn checked(rig: &Rig) -> Vec<bool> {
    let ends = rig.bodies().into_iter().filter_map(|b| match b {
        Body::Told { key, value, .. } if key == crate::native::team::CHECKED => {
            value["ok"].as_bool()
        }
        _ => None,
    });
    ends.collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_is_done_when_its_check_says_so() {
    let given = brief(&["src"], None);
    let script = vec![
        Says::Words("All done."),
        write("src/ok", "it is\n"),
        Says::Words("Now it is."),
    ];
    let mut rig = Rig::born_for(&[], script, Some((&given, shown_by("cat src/ok"))));
    rig.say("Outcome: a").await;
    assert_eq!(checked(&rig), [false, true]);
    let requests = rig.requests();
    assert!(requests[0].contains("`cat src/ok` is run"));
    assert!(requests[1].contains("This is attempt 2 at i1. The one before"));
    assert!(requests[1].contains("its check, `cat src/ok`, does not succeed"));
    assert_eq!((requests.len(), rig.end()), (3, TurnEnd::Done));
    // One that does nothing about it is heard, and its parent learns how the check ended.
    let script = vec![Says::Words("All done."), Says::Words("It cannot be done.")];
    let mut rig = Rig::born_for(&[], script, Some((&given, shown_by("cat src/ok"))));
    rig.say("Outcome: a").await;
    assert_eq!((checked(&rig), rig.requests().len()), (vec![false], 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_that_ran_into_a_pipe_is_not_run_again_and_a_search_that_found_nothing_did_not_pass()
 {
    let after = |run: &str| {
        let ran = one(shell(run));
        vec![write("src/a.txt", "a\n"), ran, Says::Words("Done.")]
    };
    let given = brief(&["src"], None);
    let check = Some((&given, shown_by("./check.sh")));
    let mut rig = Rig::born_for(&[], after("./check.sh | tail -3"), check);
    script(&rig, "check.sh", "echo ran >> tmp/runs");
    rig.say("Outcome: a").await;
    let runs = std::fs::read_to_string(rig.work.join("tmp/runs")).unwrap();
    assert_eq!((runs.lines().count(), rig.end()), (1, TurnEnd::Done));
    let stage = |rig: &Rig| {
        rig.journal
            .list(|list| list.get(&"i1".into()).unwrap().stage)
    };
    assert_eq!(stage(&rig), Stage::Verified);
    let search = "grep -c wanted src/a.txt";
    let check = Some((&given, shown_by(search)));
    let mut rig = Rig::born_for(&[], after(search), check);
    rig.say("Outcome: a").await;
    assert_eq!(checked(&rig), [false]);
    assert_ne!(stage(&rig), Stage::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_check_goes_on_failing_gets_a_stronger_model_and_no_more_than_it_may() {
    let mut given = brief(&["src"], None);
    given.up_to = Some("T3".into());
    let tries = |n: usize| (0..n).map(|n| write("src/a.txt", &format!("{n}\n")));
    // Each try changes something, or there would be nothing to check again.
    let script = tries(3).flat_map(|edit| [edit, Says::Words("Done.")]);
    let mut rig = Rig::born_for(
        &[],
        script.collect(),
        Some((&given, shown_by("cat src/ok"))),
    );
    rig.set(&[("tier", json!("T4"))]);
    rig.say("Outcome: a").await;
    // Twice below, then once with the strongest that it may have.
    assert_eq!(checked(&rig), [false; 3]);
    let requests = rig.requests();
    let at = |tier: &str| {
        let name = format!("\"model\":\"{tier}\"");
        requests.iter().filter(|r| r.contains(&name)).count()
    };
    assert_eq!((at("T4"), at("T3"), at("T2")), (4, 2, 0));
    let efforts = requests.iter().map(|r| r.contains(r#""effort":"high""#));
    let efforts: Vec<bool> = efforts.collect();
    assert_eq!(efforts, [false, false, true, true, true, true]);
    for (at, attempt) in [(2, "attempt 2 at i1"), (4, "attempt 3 at i1")] {
        assert!(requests[at].contains(attempt), "{attempt}");
        // Of the attempt before it knows the files and nothing that was said.
        assert!(!requests[at].contains(r#""role":"assistant""#), "{attempt}");
        assert!(requests[at].contains("src/a.txt"), "{attempt}");
    }
    let item = rig
        .journal
        .list(|list| list.get(&"i1".into()).unwrap().clone());
    assert_eq!((item.stage, item.attempt), (Stage::Errored, 3));
    let events = rig.journal.events().unwrap();
    let tries = crate::native::team::tries(&events.iter().collect::<Vec<_>>());
    assert_eq!(tries, [("T4".to_owned(), false), ("T3".to_owned(), false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_child_is_changing_is_left_to_it_and_it_knows_the_persons_words() {
    let mut rig = Rig::new(vec![
        start(&["src"], &json!({})),
        start(&["src/parse"], &json!({})),
        write("src/a.txt", "one\n"),
        write("docs/a.md", "two\n"),
        start(&["lib"], &json!({ "check": "cat lib/ok" })),
        Says::Words("Both are at work."),
        Says::Words("I have passed it on."),
    ]);
    rig.tell("Make it fast, and never touch the vault.");
    rig.waiting(6).await;
    let results = rig.results();
    assert!(
        results[1].contains("is at work on src (the parser is fast)"),
        "{}",
        results[1]
    );
    assert!(
        results[2].contains("`tell` it what has to change"),
        "{}",
        results[2]
    );
    assert!(!rig.work.join("src/a.txt").exists() && rig.work.join("docs/a.md").exists());
    let posted = rig.posted();
    let words = posted[1].1["content"][0]["text"].as_str().unwrap();
    assert!(
        words.ends_with("1. Make it fast, and never touch the vault."),
        "{words}"
    );
    assert_eq!(posted[2].1["item"]["check"], json!({ "run": "cat lib/ok" }));
    assert_eq!(rig.journal.now().children, 2);
    assert!(!rig.last_words().contains("not told of what"));
    rig.tell("Keep the old names.");
    rig.until(|rig| rig.requests().len() == 7).await;
    let words = rig.last_words();
    assert!(
        words.contains("At work, and not told of what the user says now: "),
        "{words}"
    );
}

/// A child whose check goes on failing while it works, which it runs itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_goes_on_failing_its_check_gets_room_once_without_asking() {
    let given = Brief {
        kind: Some(Kind::Development),
        ..brief(&["src"], None)
    };
    let miss = |n: usize| {
        let edit = write("src/a.txt", &format!("{n}\n"));
        [edit, one(shell("cat src/ok"))]
    };
    let mut script: Vec<Says> = (0..4).flat_map(miss).collect();
    script.extend([write("src/ok", "it is\n"), Says::Words("Now it is.")]);
    let item = Added {
        within_min: Some(20),
        ..shown_by("cat src/ok")
    };
    let mut rig = Rig::born_for(&[], script, Some((&given, item)));
    rig.say("Outcome: a").await;
    let item = rig
        .journal
        .list(|list| list.get(&"i1".into()).unwrap().clone());
    assert_eq!(
        (item.stage, item.attempt, item.raises),
        (Stage::Verified, 1, 1)
    );
    assert_eq!(item.add.within_min, Some(40));
    let requests = rig.requests();
    assert!(requests[0].contains("It was given about 20 min"));
    assert!(requests[0].contains("development: Build what is asked"));
    let first = requests
        .iter()
        .position(|r| r.contains(r#""effort":"high""#));
    assert_eq!(first, Some(6), "after the third failure");
    assert!(requests[6].contains("has failed 3 times"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_asks_for_more_once_and_names_what_it_found() {
    let given = brief(&["src"], None);
    let more = |found: &str| Says::Call("list", json!({ "set": { "item": "i1", "more": found } }));
    let script = vec![
        write("src/a.rs", "a\n"),
        more("it is harder than it looks"),
        more("src/a.rs holds two grammars"),
        more("src/a.rs holds three"),
        write("src/ok", "it is\n"),
        Says::Words("Done."),
    ];
    let mut rig = Rig::born_for(&[], script, Some((&given, shown_by("cat src/ok"))));
    rig.say("Outcome: a").await;
    let results = rig.results();
    assert!(
        results[1].contains("Name in `more` the file"),
        "{}",
        results[1]
    );
    assert!(results[2].contains("high effort"), "{}", results[2]);
    assert!(results[3].contains("had more once"), "{}", results[3]);
    let hard = rig.requests();
    let hard = hard.iter().filter(|r| r.contains(r#""effort":"high""#));
    assert_eq!(hard.count(), 3);
}

/// Whoever leads looks at an answer and finds it wrong.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_lead_finds_wanting_begins_anew_in_a_window_of_its_own() {
    let given = Brief {
        kind: Some(Kind::Research),
        ..brief(&[], None)
    };
    let script = vec![
        Says::Words("Version 3 is the last one."),
        Says::Words("It is version 4."),
    ];
    let mut rig = Rig::born(&[], script, Some(&given));
    rig.say("Outcome: a").await;
    let wrong = ListChange::Verify {
        ok: false,
        by: How::Look,
        shown: "their own page says 4".into(),
    };
    super::list::from_the_lead(&mut rig, "p#9", "i1", wrong, None);
    rig.until(|rig| rig.requests().len() == 2).await;
    let request = rig.requests()[1].clone();
    assert!(request.contains("whoever looked at it found: their own page says 4."));
    assert!(request.contains(r#""effort":"high""#));
    assert!(!request.contains("Version 3 is the last one"));
    let item = rig
        .journal
        .list(|list| list.get(&"i1".into()).unwrap().clone());
    assert_eq!((item.attempt, item.is_wanting), (2, false));
}

/// Its conversation holds what the person said, so whoever leads keeps it, and the effort too.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_its_own_keeps_its_window_and_is_told_to_doubt_its_reading() {
    let add = json!({"add": [{"text": "one", "kind": "development", "check": "test -e a.txt"}]});
    let mut rig = Rig::new(vec![
        Says::Call("list", add),
        write("b.txt", "b\n"),
        Says::Words("Done."),
        write("a.txt", "a\n"),
        Says::Words("Now it is."),
    ]);
    rig.set(&[("tier", json!("T3"))]);
    rig.say("go").await;
    let requests = rig.requests();
    let last = &requests[3];
    assert!(last.contains("This is attempt 2 at i1"));
    assert!(last.contains(r#""role":"assistant""#) && last.contains(r#""effort":"medium""#));
    assert!(requests[2].contains("development: Build what is asked"));
    assert_eq!((requests.len(), rig.end()), (5, TurnEnd::Done));
}
