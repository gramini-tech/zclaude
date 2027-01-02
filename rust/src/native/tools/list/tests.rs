use serde_json::json;

use super::super::testkit::{cx, held};
use super::*;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Call, Listed, Part, RunEnd, Stop, Touched, Was};
use crate::session::ids::SessionId;
use crate::session::list::{Added, Changed, ListChange};

fn list(cx: &Cx, input: &Value) -> (bool, String) {
    let done = held(List.run(input, cx));
    (done.how == RunEnd::Ok, say_all(&done.shown))
}

fn said(cx: &Cx, words: &str) {
    let said = Body::Said {
        id: ItemId::fresh(),
        by: Author::Owner { at: "deck".into() },
        content: vec![Block::text(words)],
    };
    cx.journal.append(said).unwrap();
}

fn replied(cx: &Cx, part: Part, stop: Stop) {
    let replied = Body::Replied {
        id: ItemId::fresh(),
        upto: 0,
        parts: vec![part],
        stop,
        request: None,
        kept: None,
        used: None,
    };
    cx.journal.append(replied).unwrap();
}

/// A call and its result in the log; `output` is the number of what it printed.
fn ran(cx: &Cx, (id, name, input): (&str, &str, Value), ok: bool, touched: &[&str], output: &str) {
    let call = Call {
        id: id.into(),
        name: name.into(),
        input,
    };
    replied(cx, Part::Call(call), Stop::Calls);
    let touched = touched.iter().map(|path| Touched {
        path: (*path).into(),
        before: Was::Absent,
        after: Was::Lost,
    });
    let output = (!output.is_empty()).then(|| Block::Output {
        pile: output.into(),
        from: 0,
        len: 1,
        exit: Some(0),
    });
    let ran = Body::Ran {
        call: id.into(),
        how: if ok {
            RunEnd::Ok
        } else {
            RunEnd::Failed { exit: Some(1) }
        },
        shown: output.into_iter().collect(),
        full: None,
        touched: touched.collect(),
    };
    cx.journal.append(ran).unwrap();
}

fn command(cx: &Cx, id: &str, run: &str, ok: bool) {
    ran(cx, (id, "shell", json!({ "run": run })), ok, &[], "");
}

fn edited(cx: &Cx, id: &str, paths: &[&str]) {
    ran(cx, (id, "edit", json!({})), true, paths, "");
}

fn done(cx: &Cx, item: &str, evidence: &str) -> (bool, String) {
    list(cx, &json!({"done": {"item": item, "evidence": evidence}}))
}

/// The answer has all of `parts`, and it went as `is_ok` says.
#[track_caller]
fn says((ok, out): &(bool, String), is_ok: bool, parts: &[&str]) {
    assert_eq!(*ok, is_ok, "{out}");
    for part in parts {
        assert!(out.contains(part), "{part:?} in\n{out}");
    }
}

/// This session was started by another one, which gave it one item.
fn led(cx: &mut Cx, added: Added) {
    let mut opened = crate::session::log::testkit::opened("k");
    opened.parent = Some("p".into());
    let home = cx.journal.home().clone();
    drop(crate::session::log::Writer::open(&home, opened).unwrap());
    let journal = crate::session::journal::Journal::resume(&home, &"k".into()).unwrap();
    let given = Listed {
        item: "i1".into(),
        change: ListChange::Add(added),
        by: Some(Author::Session {
            session: SessionId::from("p"),
        }),
        heard: None,
    };
    journal.append(Body::Listed(given)).unwrap();
    cx.journal = std::sync::Arc::new(journal);
}

#[test]
fn an_item_is_done_only_by_a_call_that_shows_it_and_is_newer_than_the_change() {
    let (_dir, cx) = cx();
    let added = list(&cx, &json!({"add": [{"text": "parse dates"}, "and times"]}));
    says(
        &added,
        true,
        &["i1 added.", "i2 added.", "Next: i1 (5) parse dates: new"],
    );
    edited(&cx, "e1", &["src/a.rs"]);
    command(&cx, "red", "cargo test dates", false);
    command(&cx, "green", "cargo test dates", true);
    command(&cx, "read", "cat src/a.rs", true);
    for (evidence, why) in [
        ("nothing", "No command"),
        ("red", "did not succeed"),
        ("e1", "only reads"),
        ("read", "only reads"),
        ("", "give `evidence`"),
    ] {
        says(&done(&cx, "i1", evidence), false, &[why]);
    }
    edited(&cx, "e2", &["docs/a.md", "tmp/x.rs"]);
    says(
        &done(&cx, "i1", "green"),
        true,
        &["parse dates: verified (checked: green)", "Next: i2"],
    );
    edited(&cx, "e3", &["src/a.rs"]);
    says(
        &done(&cx, "i2", "cargo  test dates"),
        false,
        &["older than the last change to src/a.rs"],
    );
    says(
        &done(&cx, "i1", "green"),
        true,
        &["i1 is verified already."],
    );
    let verdict = json!({"verify": {"item": "i1", "ok": true, "shown": "it"}});
    says(&list(&cx, &verdict), true, &["i1 is verified already."]);
    let run = json!({ "run": "cargo test dates" });
    ran(&cx, ("a", "shell", run), true, &[], "7");
    says(&done(&cx, "i2", "#9"), false, &["No command", "#7 `"]);
    says(
        &done(&cx, "and times", "#7: all of it"),
        true,
        &["verified", "Nothing is open."],
    );
}

#[test]
fn a_check_is_a_command_that_decides_by_itself() {
    let (_dir, cx) = cx();
    let one = json!({"add": {"text": "make it", "kind": "development", "check": "test -e ok"}});
    says(&list(&cx, &one), true, &["i1 added."]);
    says(
        &done(&cx, "i1", "I looked"),
        false,
        &["i1 is not done", "`test -e ok` does not succeed"],
    );
    std::fs::write(cx.cwd.join("ok"), "").unwrap();
    says(
        &list(&cx, &json!({"done": "i1"})),
        true,
        &["verified (its check passes)"],
    );
}

#[test]
fn a_question_is_done_with_its_answer_and_with_nothing_else() {
    let (_dir, cx) = cx();
    list(&cx, &json!({"add": "why is it slow?"}));
    command(&cx, "t", "cargo test", true);
    says(&done(&cx, "i1", "t"), false, &["only an answer"]);
    let words = Part::Text {
        text: "The index is missing.".into(),
    };
    replied(&cx, words, Stop::Done);
    says(
        &done(&cx, "i1", "#39 git log"),
        true,
        &["verified (answered)"],
    );
}

#[test]
fn a_quote_is_the_persons_own_and_only_their_words_take_it_off() {
    let (_dir, cx) = cx();
    said(&cx, "Do the export.\nActually, forget the  PDF part.");
    let add = json!({"add": [
        {"text": "export", "words": "do the export"},
        {"text": "PDF export", "words": "forget the PDF part"},
        {"text": "a cache", "words": "add a cache"},
    ]});
    says(
        &list(&cx, &add),
        true,
        &["i3 added. Without its words", "\"add a cache\""],
    );
    let by = |item: &str, why: &str| list(&cx, &json!({"set": {"item": item, "cancel": why}}));
    says(&by("i2", "skip the PDF"), false, &["only words of theirs"]);
    says(
        &by("i2", "forget the PDF part"),
        true,
        &["PDF export: cancelled"],
    );
    says(
        &by("i3", "not needed"),
        true,
        &["a cache: cancelled (not needed)"],
    );
}

#[test]
fn items_may_name_each_other_before_they_are_there_and_never_in_a_circle() {
    let (_dir, cx) = cx();
    let add = json!({"add": [
        {"text": "one", "kind": "review", "needs": "i2"},
        {"text": "two", "rank": 8},
        {"text": "three", "found": "i1", "rank": 12},
        {"text": "four", "kind": "poetry"},
        {"text": "five", "found": "i1"},
    ]});
    let said = list(&cx, &add);
    says(
        &said,
        false,
        &[
            "`rank` is 0 to 9.",
            "There is no kind \"poetry\"",
            "Next: i2 (5) two",
        ],
    );
    let kind = |id: &str| {
        cx.journal
            .list(|list| list.get(&id.into()).unwrap().add.kind)
    };
    assert_eq!(kind("i3"), Some(Kind::Review), "as what it was found by");
    assert_eq!(kind("i2"), Some(Kind::Development));
    let circle = json!({"set": {"item": "i2", "needs": ["i1"]}});
    says(&list(&cx, &circle), false, &["nobody could begin"]);
    let set = json!({"set": [{"item": "i2", "hold": "no key yet"}, {"item": "i3"}]});
    says(
        &list(&cx, &set),
        false,
        &["two: blocked (no key yet)", "Say what is otherwise with i3"],
    );
    says(
        &list(&cx, &json!({})),
        true,
        &["i3 (5) five: new\n", "0 verified."],
    );
}

#[test]
fn what_waits_for_another_item_is_not_held_too() {
    let (_dir, cx) = cx();
    let add = json!({"add": [{"text": "the lexer", "check": "true"},
        {"text": "the parser", "check": "true", "needs": ["i1"]}]});
    says(&list(&cx, &add), true, &["i2 added"]);
    let held = list(
        &cx,
        &json!({"set": {"item": "i2", "hold": "waits for i1", "status": "nothing yet"}}),
    );
    says(
        &held,
        true,
        &["i2 begins by itself once i1 is verified: no hold is needed"],
    );
    let item = cx
        .journal
        .list(|list| list.get(&"i2".into()).unwrap().clone());
    assert!(item.hold.is_none() && item.status.is_some(), "{item:?}");
    says(
        &list(&cx, &json!({"set": {"item": "i2", "hold": "waits for i1"}})),
        true,
        &["no hold is needed"],
    );
    list(
        &cx,
        &json!({"set": {"item": "i1", "hold": "once I say go"}}),
    );
    let item = cx
        .journal
        .list(|list| list.get(&"i1".into()).unwrap().clone());
    assert!(item.hold.is_some());
}

#[test]
fn what_makes_no_sense_is_said_and_a_note_is_kept() {
    let (_dir, cx) = cx();
    says(
        &list(&cx, &json!({})),
        true,
        &["Nothing is open; 0 verified."],
    );
    says(
        &list(&cx, &json!({"add": [{"text": " "}]})),
        false,
        &["An item needs a text."],
    );
    says(
        &list(&cx, &json!({"close": "i1"})),
        false,
        &["Nothing was listed"],
    );
    says(&done(&cx, "i9", "x"), false, &["There is no item \"i9\""]);
    let note = json!({"note": {"text": "Retries are 3.", "when": "edit *.ts"}});
    says(&list(&cx, &note), true, &["Noted."]);
    list(&cx, &json!({"add": "a"}));
    says(
        &list(&cx, &json!({"add": "a"})),
        true,
        &["Already open as i1."],
    );
    says(
        &list(&cx, &json!({"limit": 90})),
        true,
        &["The request has 90 min from now."],
    );
    says(
        &list(&cx, &json!({"add": {"text": "b", "to": "a"}})),
        false,
        &["has no children"],
    );
}

#[test]
fn a_child_mends_the_check_that_it_set_itself_until_its_lead_sets_one() {
    let (_dir, mut cx) = cx();
    led(&mut cx, Added::new("sum it").of(Kind::Data));
    let set = |check: &str| json!({"set": {"item": "i1", "check": check}});
    says(&list(&cx, &set("sum b.txt")), true, &["i1 (5) sum it"]);
    says(&list(&cx, &set("true")), true, &["i1 (5) sum it"]);
    let given = Listed {
        item: "i1".into(),
        change: ListChange::Set(Changed {
            check: Some(How::Look),
            ..Changed::default()
        }),
        by: Some(Author::Session {
            session: SessionId::from("p"),
        }),
        heard: None,
    };
    cx.journal.append(Body::Listed(given)).unwrap();
    says(&list(&cx, &set("true")), false, &["keeps its check"]);
}

#[test]
fn a_child_keeps_to_what_it_was_given() {
    let (_dir, mut cx) = cx();
    led(
        &mut cx,
        Added::new("read it").of(Kind::Research).shown_by(How::Look),
    );
    let set = json!({"set": {"item": "i1", "check": "true"}});
    says(&list(&cx, &set), false, &["keeps its check"]);
    let cancel = json!({"set": {"item": "i1", "cancel": "dull"}});
    says(&list(&cx, &cancel), false, &["was given to you"]);
    let add = json!({"add": {"text": "another thing", "to": "lead"}});
    says(
        &list(&cx, &add),
        true,
        &["i2 is with whoever leads you.", "Next: i1"],
    );
    list(&cx, &json!({"start": "i1"}));
    command(&cx, "t", "cargo test", true);
    says(&done(&cx, "i1", "t"), true, &["read it: complete"]);
    let verify = json!({"verify": {"item": "i1", "ok": true, "shown": "all there"}});
    says(
        &list(&cx, &verify),
        false,
        &["is yours: somebody else verifies it"],
    );
}

#[test]
fn a_reader_judges_for_the_lead_once_it_has_answered() {
    let (_dir, cx) = cx();
    list(
        &cx,
        &json!({"add": {"text": "the fence", "check": "reader"}}),
    );
    list(&cx, &json!({"start": "i1"}));
    edited(&cx, "e", &["src/a.rs"]);
    command(&cx, "t", "cargo test", true);
    says(&done(&cx, "i1", "t"), true, &["the fence: complete"]);
    let verify = json!({"verify": {"item": "i1", "ok": true, "shown": "it found nothing"}});
    says(&list(&cx, &verify), false, &["Nothing was looked at since"]);
    let answer = Body::Said {
        id: "k#4".into(),
        by: Author::Session {
            session: "k".into(),
        },
        content: vec![Block::text("It found nothing.")],
    };
    cx.journal.append(answer).unwrap();
    says(
        &list(&cx, &verify),
        true,
        &["the fence: verified (it found nothing)"],
    );
}

#[test]
fn what_an_answer_has_shown_is_on_record() {
    let (_dir, cx) = cx();
    list(&cx, &json!({"add": {"text": "make it", "check": "true"}}));
    list(&cx, &json!({"done": "i1"}));
    let events = cx.journal.events().unwrap();
    let shown = events.iter().rev().find_map(|event| match &event.body {
        Body::Told { key, value, .. } if key == SHOWN => Some(value.clone()),
        _ => None,
    });
    let news = cx.journal.list(|list| list.get(&"i1".into()).unwrap().news);
    assert_eq!(shown, Some(json!({ "i1": news })));
}

#[test]
fn whoever_works_on_an_item_says_how_far_it_is_and_nobody_gives_it_back_without() {
    let (_dir, mut cx) = cx();
    led(&mut cx, Added::new("the export").of(Kind::Development));
    list(&cx, &json!({"start": "i1"}));
    let back = json!({"set": {"item": "i1", "to": "lead"}});
    says(&list(&cx, &back), false, &["Say in `status`"]);
    let status = "two of four\n  cases pass; next: time zones";
    let set = json!({"set": {"item": "i1", "status": status}});
    says(
        &list(&cx, &set),
        true,
        &["in progress, 0 of 30 min; just now: two of four cases pass; next: time zones"],
    );
    let last = json!({"set": {"item": "i1", "status": "no zone file here", "to": "lead"}});
    says(&list(&cx, &last), true, &["i1 is given back."]);
    let left = |list: &Items| list.get(&"i1".into()).unwrap().left_off().unwrap();
    assert_eq!(
        cx.journal.list(left),
        "not finished; last status: no zone file here"
    );
}

#[test]
fn what_cannot_be_done_is_given_up_with_the_reason() {
    let (_dir, cx) = cx();
    list(&cx, &json!({"add": {"text": "the export"}}));
    list(&cx, &json!({"start": "i1"}));
    let fail = json!({"set": {"item": "i1", "status": "half", "fail": "the disk is full"}});
    says(
        &list(&cx, &fail),
        true,
        &["the export: errored (the disk is full)"],
    );
    says(
        &list(&cx, &json!({"set": {"item": "i1"}})),
        false,
        &["Say what is otherwise with i1."],
    );
}

#[test]
fn a_child_whose_evidence_is_weak_hears_that_its_answer_will_do() {
    let (_dir, mut cx) = cx();
    led(&mut cx, Added::new("print it").of(Kind::Operations));
    list(&cx, &json!({"start": "i1"}));
    command(&cx, "t", "cat a.txt", true);
    says(
        &done(&cx, "i1", "t"),
        false,
        &["only reads", "your answer completes i1"],
    );
}

#[test]
fn a_finding_is_shown_by_where_it_was_read() {
    let (_dir, mut cx) = cx();
    let mut added = Added::new("which versions are maintained").of(Kind::Research);
    added.check = Some(How::Look);
    led(&mut cx, added);
    list(&cx, &json!({"start": "i1"}));
    let sources = "example.org/versions says so, read today";
    let out = done(&cx, "i1", sources);
    says(&out, false, &["No command"]);
    let web = json!({"url": "https://example.org/versions"});
    ran(&cx, ("w", "web", web), true, &[], "");
    says(&done(&cx, "i1", sources), true, &["i1", "complete"]);
}

#[test]
fn what_only_the_user_can_show_is_done_with_their_words() {
    let (_dir, cx) = cx();
    said(&cx, "Do nothing before I say go. Then print it.");
    list(
        &cx,
        &json!({"add": {"text": "the user has said go", "kind": "planning", "check": "look"}}),
    );
    // The request itself holds the word too.
    says(
        &done(&cx, "i1", "user: go"),
        false,
        &["has not written \"go\" since i1"],
    );
    says(&done(&cx, "i1", "the user said go"), false, &["`user:`"]);
    said(&cx, "Go ahead, please.");
    says(
        &done(&cx, "i1", "user: go on now"),
        false,
        &["has not written"],
    );
    says(
        &done(&cx, "i1", "user: go ahead"),
        true,
        &["verified (observed: user: go ahead)"],
    );
}

#[test]
fn a_check_that_is_a_sentence_is_left_out_and_said() {
    let (_dir, cx) = cx();
    let sentence = "git diff shows only a.txt and the diff is right";
    let add = json!({"add": {"text": "one", "check": sentence}});
    let said = list(&cx, &add);
    says(
        &said,
        true,
        &["i1 added.", "Without its check", "is a sentence"],
    );
    let item = |cx: &Cx| cx.journal.list(|list| list.items()[0].clone());
    assert_eq!(item(&cx).add.check(), None);
    let set = json!({"set": {"item": "i1", "check": sentence}});
    says(&list(&cx, &set), false, &["is a sentence"]);
}
