//! The list during a turn: what is said without the model, what sends it back, and what it is not
//! asked for.

use super::task::{brief, start};
use super::*;
use crate::model::kinds::Kind;
use crate::session::list::{Changed, Rank, Stage};

fn shell(run: &str) -> Says {
    Says::Call("shell", json!({ "run": run }))
}

fn list(input: Value) -> Says {
    Says::Call("list", input)
}

fn stage(rig: &Rig, item: &str) -> Stage {
    rig.journal
        .list(|list| list.get(&item.into()).unwrap().stage)
}

/// What was said of an item, by the word for the change and who said it.
fn changes(rig: &Rig, id: &str) -> Vec<(String, bool)> {
    let all = rig.bodies().into_iter().filter_map(|body| match body {
        Body::Listed(listed) if listed.item == id.into() => {
            let word = serde_json::to_value(&listed.change).unwrap()["do"].to_string();
            Some((
                word.trim_matches('"').to_owned(),
                listed.by == Some(Author::Harness),
            ))
        }
        _ => None,
    });
    all.collect()
}

/// The words of the facts that were told under `key`.
fn told(rig: &Rig, key: &str) -> Vec<String> {
    let all = rig.bodies().into_iter().filter_map(|body| match body {
        Body::Told { key: of, text, .. } if of == key && !text.is_empty() => Some(text),
        _ => None,
    });
    all.collect()
}

/// An order of whoever leads this session about an item of its list.
fn from_the_lead(rig: &mut Rig, id: &str, item: &str, change: ListChange, heard: Option<u64>) {
    let order = Order {
        id: OrderId(id.into()),
        by: Author::Session {
            session: "p".into(),
        },
        what: What::List {
            item: Some(item.into()),
            change,
            of: None,
            heard,
        },
    };
    assert_eq!(rig.journal.take(&order), Ok(Taken::New));
    held(rig.running.as_mut().unwrap().order(&order)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_begins_the_next_item_and_its_check_ends_it_without_a_word() {
    let add = json!({"add": [
        {"text": "one", "kind": "development", "check": "test -e a.txt"},
        {"text": "two", "kind": "development", "check": "test -e b.txt"},
    ]});
    let mut rig = Rig::new(vec![
        list(add),
        write("a.txt", "a\n"),
        shell("test -e a.txt"),
        write("b.txt", "b\n"),
        Says::Words("Both are done."),
    ]);
    rig.say("go").await;
    let own = |word: &str| (word.to_owned(), true);
    let life = [
        ("add".to_owned(), false),
        own("start"),
        own("done"),
        own("verify"),
    ];
    assert_eq!(changes(&rig, "i1"), life);
    assert_eq!(changes(&rig, "i2"), life, "its check is run at the end");
    assert_eq!((rig.requests().len(), rig.end()), (5, TurnEnd::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_goes_on_while_something_is_ready_and_not_for_ever() {
    let mut rig = Rig::new(vec![
        list(json!({"add": "the export"})),
        Says::Words("All done."),
        Says::Words("Yes, all done."),
        Says::Words("I said so."),
        Says::Words("never asked"),
    ]);
    rig.say("do the export").await;
    let ready = told(&rig, "ready");
    assert_eq!(ready.len(), 2, "{ready:?}");
    assert!(ready[0].contains("i1 (5) the export: new"), "{ready:?}");
    assert_eq!((rig.requests().len(), rig.journal.now().open), (4, 1));
    // What it says itself is no news to it.
    assert_eq!(told(&rig, "list"), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_longer_request_is_questioned_before_the_first_change_and_its_points_are_named() {
    let request = "1. read the dates as UTC\n2. keep the old flag\n3. warn when both are given";
    let add = json!({"add": {"text": "UTC", "kind": "development", "words": "the dates as UTC", "check": "test -e a.txt"}});
    let mut rig = Rig::new(vec![
        list(add),
        write("a.txt", "a\n"),
        Says::Words("None."),
        write("a.txt", "a\n"),
        Says::Words("All of it is done."),
        Says::Words("The others ask for nothing."),
        shell("test -s a.txt"),
        Says::Words("An empty file was the case that nothing had tried."),
    ]);
    rig.say(request).await;
    let results = rig.results();
    assert!(
        results[1].contains("a question comes before the first change"),
        "{results:?}"
    );
    assert_eq!(told(&rig, "adviser").len(), 2);
    let points = told(&rig, "points");
    assert_eq!(
        points.len(),
        2,
        "beside the first change and at the end: {points:?}"
    );
    assert!(
        points[0].contains("- keep the old flag\n- warn when both are given"),
        "{points:?}"
    );
    assert!(!points[0].contains("UTC"));
    assert_eq!(
        (stage(&rig, "i1"), rig.requests().len()),
        (Stage::Verified, 8)
    );
    let cases = told(&rig, "cases");
    assert_eq!(cases.len(), 1, "once a request: {cases:?}");
    assert!(
        cases[0].starts_with("The checks of i1 pass, and you chose them."),
        "{cases:?}"
    );
    // A short one is not questioned.
    let mut rig = Rig::new(vec![write("a.txt", "a\n"), Says::Words("done")]);
    rig.say("make a").await;
    assert_eq!((told(&rig, "adviser").len(), rig.requests().len()), (0, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_not_questioned_again_once_the_window_was_folded_up() {
    let request = "1. read the dates as UTC\n2. keep the old flag\n3. warn when both are given";
    let folded_after = Says::Words("Summary: a.txt is written.");
    let mut rig = Rig::new(vec![
        write("a.txt", "a\n"),
        Says::Words("None."),
        write("a.txt", "a\n"),
        shell("sleep 1"),
        folded_after,
        write("b.txt", "b\n"),
        Says::Words("All of it is done."),
        Says::Words("The others ask for nothing."),
    ]);
    let content = vec![Block::text(request)];
    rig.order(What::Say { content }).unwrap();
    while rig.requests().len() < 4 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.order(What::Compact).unwrap();
    rig.quiet(8).await;
    let has_folded = |b: &Body| matches!(b, Body::Folded { .. });
    assert!(rig.bodies().iter().any(has_folded));
    assert_eq!(told(&rig, "adviser").len(), 2);
    assert_eq!((told(&rig, "points").len(), rig.end()), (2, TurnEnd::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_later_change_breaks_is_found_before_the_end() {
    let add = json!({"add": {"text": "a says yes", "kind": "development", "check": "grep -q yes src/a.sh"}});
    let mut rig = Rig::new(vec![
        list(add),
        write("src/a.sh", "echo yes\n"),
        shell("grep -q yes src/a.sh"),
        shell("echo 'echo no' > src/a.sh"),
        Says::Words("All done."),
        shell("echo 'echo yes' > src/a.sh"),
        Says::Words("Now it is."),
    ]);
    rig.say("make a").await;
    let undone = told(&rig, "undone");
    assert_eq!(undone.len(), 1, "{:#?}", rig.bodies());
    assert!(
        undone[0].contains("i1 was done, and something has changed since"),
        "{undone:?}"
    );
    assert_eq!(stage(&rig, "i1"), Stage::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_waits_for_what_it_needs_without_a_request() {
    let given = brief(&["src"], None);
    let item = Added {
        needs: vec!["lead/i7".into()],
        ..Added::new("the parser is fast").of(Kind::Development)
    };
    let script = vec![
        Says::Words("The grammar is not there yet."),
        Says::Words("Done."),
    ];
    let mut rig = Rig::born_for(&[], script, Some((&given, item)));
    let i7 = |change| (change, Some(3));
    let (change, heard) = i7(ListChange::Add(Added::new("the grammar")));
    from_the_lead(&mut rig, "p#3", "lead/i7", change, heard);
    let urgent = Added {
        rank: Rank::URGENT,
        ..Added::new("the site is down")
    };
    from_the_lead(&mut rig, "p#4", "lead/i8", ListChange::Add(urgent), Some(4));
    // Its brief is work like the rest. Words of the person's would go before.
    let brief = Order {
        id: OrderId("p#6".into()),
        by: Author::Session {
            session: "p".into(),
        },
        what: What::Say {
            content: vec![Block::text("Outcome: a")],
        },
    };
    assert_eq!(rig.journal.take(&brief), Ok(Taken::New));
    held(rig.running.as_mut().unwrap().order(&brief)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.requests().len(), 0, "everybody stands still");
    let over = || ListChange::Verify {
        ok: true,
        by: How::Look,
        shown: "seen".into(),
    };
    from_the_lead(&mut rig, "p#7", "lead/i8", over(), Some(7));
    rig.until(|rig| rig.requests().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        (rig.requests().len(), stage(&rig, "i1")),
        (1, Stage::New),
        "it rests until its lead has the grammar"
    );
    from_the_lead(&mut rig, "p#8", "lead/i7", over(), Some(8));
    rig.quiet(2).await;
    assert_eq!(stage(&rig, "i1"), Stage::Complete);
    assert_eq!(rig.end(), TurnEnd::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_item_from_the_lead_wakes_a_child_that_has_answered() {
    let script = vec![
        Says::Words("The first is done."),
        Says::Words("The second too."),
    ];
    let mut rig = Rig::born(&[], script, Some(&brief(&["src"], None)));
    rig.say("Outcome: a").await;
    assert_eq!(
        (stage(&rig, "i1"), rig.requests().len()),
        (Stage::Complete, 1)
    );
    let second = Added::new("the second part").of(Kind::Research);
    let order = Order {
        id: OrderId("p#9".into()),
        by: Author::Session {
            session: "p".into(),
        },
        what: What::List {
            item: None,
            change: ListChange::Add(second),
            of: None,
            heard: None,
        },
    };
    assert_eq!(rig.journal.take(&order), Ok(Taken::New));
    held(rig.running.as_mut().unwrap().order(&order)).unwrap();
    rig.until(|rig| rig.requests().len() == 2).await;
    assert!(
        rig.last_words()
            .contains("On your list:\\ni2 (5) the second part: new")
    );
}

/// The child itself answers nothing here: its daemon only takes notes.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_a_child_does_not_take_up_is_said_so_and_an_end_counts_once_it_was_stopped() {
    let mut rig = Rig::new(vec![
        start(&["src"], &json!({})),
        Says::Words("It is on its way."),
        list(json!({"set": {"item": "a/i1", "rank": 2}})),
        Says::Call("task", json!({"stop": "a"})),
        list(json!({"set": {"item": "a/i1", "cancel": "it does not move"}})),
        Says::Words("It is off the list."),
    ]);
    rig.tell("make it fast");
    let child = rig.waiting(2).await;
    let added = Added::new("the parser is fast").of(Kind::Development);
    let add = Order {
        id: OrderId(format!("{child}#3")),
        by: Author::Session { session: child },
        what: What::List {
            item: Some("a/i1".into()),
            change: ListChange::Add(added),
            of: None,
            heard: Some(3),
        },
    };
    assert_eq!(rig.journal.take(&add), Ok(Taken::New));
    held(rig.running.as_mut().unwrap().order(&add)).unwrap();
    rig.tell("stop it");
    rig.until(|rig| rig.requests().len() == 6).await;
    let results = rig.results();
    let set = results.iter().find(|said| said.contains("a/i1 (5)"));
    let set = set.unwrap_or_else(|| panic!("{results:#?}"));
    assert!(
        set.contains("a has been told, and has not taken it up yet"),
        "{set}"
    );
    assert_eq!(stage(&rig, "a/i1"), Stage::Cancelled);
    let last = results.last().unwrap();
    assert!(last.contains("cancelled (it does not move)"), "{last}");
}

/// What the log holds of a worker that ended inside a command: its reply, and no end of the call.
fn cut_inside_a_command(at: usize) -> Body {
    let call = crate::session::event::Call {
        id: format!("cut{at}").as_str().into(),
        name: "shell".into(),
        input: json!({"run": "./ends-its-worker"}),
    };
    Body::Replied {
        id: format!("r{at}").as_str().into(),
        upto: 0,
        parts: vec![crate::session::event::Part::Call(call)],
        stop: crate::session::event::Stop::Calls,
        request: None,
        kept: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_whose_command_ends_its_worker_each_time_is_errored_and_the_turn_is_given_up() {
    let mut rig = Rig::new(vec![]);
    rig.running = None;
    let said = Body::Said {
        id: "o".into(),
        by: Author::Owner { at: "test".into() },
        content: vec![Block::text("go")],
    };
    rig.journal.append(said).unwrap();
    let added = Added::new("run it").of(Kind::Operations);
    let item = rig.journal.put(added, None).unwrap();
    rig.journal.say_of(&item, ListChange::Start, None).unwrap();
    for at in 1..=3 {
        assert_eq!(stage(&rig, "i1"), Stage::Going, "after {} ends", at - 1);
        rig.journal.append(cut_inside_a_command(at)).unwrap();
        crate::native::recover::take_up(&rig.journal).unwrap();
    }
    assert_eq!(stage(&rig, "i1"), Stage::Errored);
    let TurnEnd::Failed(fault) = rig.end() else {
        panic!("{:?}", rig.end());
    };
    assert!(fault.what.contains("three times"), "{fault:?}");
    assert_eq!(rig.requests().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_child_leaves_is_put_before_the_lead_once() {
    let mut rig = Rig::new(vec![
        start(&["src"], &json!({})),
        Says::Words("It is on its way."),
        list(json!({"set": {"item": "a/i1", "cancel": "not needed"}})),
        Says::Words("Then without it."),
    ]);
    rig.tell("make it fast");
    let child = rig.waiting(2).await;
    let heard = |seq: u64, change: ListChange| Order {
        id: OrderId(format!("{child}#{seq}")),
        by: Author::Session {
            session: child.clone(),
        },
        what: What::List {
            item: Some("a/i1".into()),
            change,
            of: None,
            heard: Some(seq),
        },
    };
    let why = crate::session::list::Failure::Cannot("the disk is full".into());
    for order in [
        heard(
            3,
            ListChange::Add(Added::new("the parser is fast").of(Kind::Development)),
        ),
        heard(4, ListChange::Start),
        heard(5, ListChange::Fail { why }),
    ] {
        assert_eq!(rig.journal.take(&order), Ok(Taken::New));
        held(rig.running.as_mut().unwrap().order(&order)).unwrap();
    }
    rig.until(|rig| rig.requests().len() >= 3).await;
    let asked = told(&rig, "decide.a/i1");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].contains("a/i1 (5) the parser is fast: errored (the disk is full)"),
        "{asked:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_told_as_it_runs_out() {
    let mut rig = Rig::new(vec![Says::Words("in time")]);
    rig.set(&[("within", json!(10))]);
    rig.say("go").await;
    assert!(
        rig.requests()[0].contains("10 min"),
        "{}",
        rig.requests()[0]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_whole_list_and_the_life_of_an_item_are_shown_without_a_model() {
    let mut rig = Rig::new(vec![
        list(
            json!({"add": {"text": "the export", "kind": "development", "check": "test -e a.txt"}}),
        ),
        write("a.txt", "a\n"),
        Says::Words("done"),
    ]);
    rig.say("go").await;
    let seen = rig.requests().len();
    let rank = ListChange::Set(Changed {
        rank: Rank::of(2),
        ..Changed::default()
    });
    assert!(
        rig.journal.say_of(&"i1".into(), rank, None).is_err(),
        "it is over"
    );
    for (line, parts) in [
        ("/list", ["the export", "verified (its check passes)"]),
        ("/list i1", ["complete i1: the export", "cdeck"]),
        ("/list i9", ["There is no item", "/list"]),
    ] {
        let content = vec![Block::text(line)];
        rig.order(What::Say { content }).unwrap();
        let shown = |rig: &Rig| {
            let bodies = rig.bodies().into_iter().rev();
            let mut shown = bodies.filter_map(|body| match body {
                Body::Shown { asked, blocks, .. } if asked == line => {
                    Some(crate::session::block::say_all(&blocks))
                }
                _ => None,
            });
            shown.next()
        };
        rig.until(|rig| shown(rig).is_some()).await;
        let said = shown(&rig).unwrap();
        assert!(
            parts.iter().all(|part| said.contains(part)),
            "{line}: {said}"
        );
    }
    assert_eq!(rig.requests().len(), seen);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_alone_can_do_an_item_and_its_check_is_run() {
    let add =
        json!({"add": {"text": "one", "kind": "development", "check": "grep -q yes src/a.txt"}});
    let mut rig = Rig::new(vec![
        list(add),
        shell("mkdir -p src && echo yes > src/a.txt"),
        Says::Words("It is there."),
    ]);
    rig.say("go").await;
    assert_eq!(stage(&rig, "i1"), Stage::Verified, "{:#?}", rig.bodies());
    assert_eq!(rig.requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_leaves_something_begun_leaves_its_status_too() {
    let last = "The parser reads dates. Time zones are missing.";
    let mut rig = Rig::new(vec![
        list(json!({"add": {"text": "the parser", "kind": "development"}})),
        write("a.txt", "a\n"),
        Says::Words("Not yet."),
        Says::Words("Still not."),
        Says::Words(last),
    ]);
    rig.say("go").await;
    let status = rig
        .journal
        .list(|list| list.get(&"i1".into()).unwrap().status.clone())
        .unwrap();
    assert_eq!(
        (status.text.as_str(), status.is_own),
        ("The parser reads dates.", false)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_begins_with_its_first_call_and_not_after_it() {
    let mut rig = Rig::new(vec![
        list(json!({"add": {"text": "how long it takes", "kind": "exploration"}})),
        shell("sleep 0.3; echo ready"),
        Says::Words("It takes a moment."),
        Says::Words("Yes."),
        Says::Words("Yes."),
    ]);
    rig.say("go").await;
    let bodies = rig.bodies();
    let start = bodies
        .iter()
        .position(|body| matches!(body, Body::Listed(l) if l.change == ListChange::Start));
    let ran = bodies
        .iter()
        .rposition(|body| matches!(body, Body::Ran { .. }));
    assert!(start.is_some() && start < ran, "{start:?} {ran:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_new_child_takes_over_names_the_items_of_its_lead_as_the_leads() {
    let add = json!({"add": [
        {"text": "the lexer", "kind": "development", "check": "test -e lexer"},
        {"text": "the parser", "kind": "development", "check": "test -e parser", "needs": ["i1"]},
    ]});
    let mut rig = Rig::new(vec![
        list(add),
        start(&["src"], &json!({ "item": "i2" })),
        Says::Words("It is on its way."),
    ]);
    rig.tell("make both");
    rig.until(|rig| !rig.posted().is_empty()).await;
    let item = rig.posted()[0].1["item"].clone();
    assert_eq!(
        (&item["from"], &item["needs"]),
        (&json!("lead/i2"), &json!(["lead/i1"])),
        "{item}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_waits_for_other_work_is_not_given_by_an_earlier_reply() {
    let add = json!({"add": [
        {"text": "a is there", "kind": "development", "check": "test -e a.txt"},
        {"text": "what a holds", "kind": "exploration", "check": "answer", "needs": ["i1"]},
    ]});
    let mut rig = Rig::new(vec![
        list(add),
        Says::Words("I begin."),
        write("a.txt", "a\n"),
        Says::Words("It holds an a."),
    ]);
    rig.say("make a and say what it holds").await;
    let ended = rig.bodies().into_iter().filter_map(|body| match body {
        Body::Listed(listed) if matches!(listed.change, ListChange::Verify { ok: true, .. }) => {
            Some(listed.item)
        }
        _ => None,
    });
    let ended: Vec<ItemId> = ended.collect();
    assert_eq!(ended, ["i1".into(), "i2".into()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn points_that_were_weighed_at_the_end_are_not_named_again() {
    let request = "1. read the dates as UTC\n2. keep the old flag\n3. work in small steps";
    let mut rig = Rig::new(vec![
        Says::Words("Both hold already."),
        write("a.txt", "a\n"),
        Says::Words("None."),
        write("a.txt", "a\n"),
        Says::Words("Done."),
    ]);
    rig.say(request).await;
    assert_eq!(told(&rig, "points").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn something_urgent_stops_a_child_between_two_calls_of_one_reply() {
    let first = "touch began; while [ ! -e go ]; do sleep 0.05; done";
    let calls = [first, "touch second"].map(|run| ("shell", json!({ "run": run })));
    let script = vec![Says::Calls(calls.into()), Says::Words("Both are there.")];
    let mut rig = Rig::born(&[], script, Some(&brief(&["src"], None)));
    rig.tell("Outcome: a");
    rig.until(|rig| rig.work.join("began").exists()).await;
    let urgent = Added {
        rank: Rank::URGENT,
        ..Added::new("the site is down")
    };
    from_the_lead(&mut rig, "p#4", "lead/i8", ListChange::Add(urgent), Some(4));
    std::fs::write(rig.work.join("go"), "").unwrap();
    let has_ended = |rig: &Rig| !rig.results().is_empty();
    rig.until(has_ended).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rig.work.join("second").exists(), "it waits");
    let over = ListChange::Verify {
        ok: true,
        by: How::Look,
        shown: "seen".into(),
    };
    from_the_lead(&mut rig, "p#7", "lead/i8", over, Some(7));
    rig.quiet(2).await;
    assert!(rig.work.join("second").exists());
}
