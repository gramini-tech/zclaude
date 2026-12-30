//! Product goes first: what is built waits on the list until it is settled what is wanted.

use super::task::{brief, start};
use super::*;
use crate::model::kinds::Kind;
use crate::native::team::Brief;
use crate::session::event::Level;
use crate::session::list::{Added, Item, ListChange, Stage};

const FRAME: &str = "Outcome: the list is sorted. Scope: the list; the export stays. Success: the \
                     newest stands first. Stories: a reader sees the newest first. Journeys: opens \
                     it and sees it; without a date it comes last. Approach: sort when it is read.";

/// A session in a project that has product go first.
fn rig(script: Vec<Says>) -> Rig {
    Rig::with(&[("work/.cdeck/guard.toml", &json!(""))], script)
}

fn list(input: Value) -> Says {
    Says::Call("list", input)
}

fn settled() -> Says {
    list(json!({ "done": [{ "item": "i1", "evidence": FRAME }] }))
}

/// Product that is put on the list and settled in one step.
fn at_once() -> Value {
    json!({ "add": { "text": "what", "kind": "product", "evidence": FRAME } })
}

fn created(names: &[&str]) -> Value {
    let one = |name: &&str| json!({ "path": name, "create": "a\n" });
    json!({ "changes": names.iter().map(one).collect::<Vec<_>>() })
}

fn item(rig: &Rig, id: &str) -> Item {
    rig.journal
        .list(|list| list.get(&id.into()).unwrap().clone())
}

fn needs(rig: &Rig, id: &str) -> Vec<String> {
    let needs = item(rig, id).add.needs.into_iter();
    needs.map(|need| need.0).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn product_and_the_work_stand_in_one_call_and_cost_no_request() {
    let add = json!({
        "add": [
            { "text": "sort it", "kind": "development", "check": "test -e src/a.rs" },
            { "text": "what is wanted", "kind": "product" },
        ],
        "done": [{ "item": "what is wanted", "evidence": FRAME }],
    });
    let script = vec![list(add), write("src/a.rs", "a\n"), Says::Words("Done.")];
    let mut rig = rig(script);
    rig.say("sort the list").await;
    assert_eq!((rig.requests().len(), rig.end()), (3, TurnEnd::Done));
    let (first, work) = (item(&rig, "i1"), item(&rig, "i2"));
    assert_eq!(first.add.kind, Some(Kind::Product), "it is put there first");
    assert_eq!(
        (first.stage, work.stage),
        (Stage::Verified, Stage::Verified)
    );
    assert_eq!(first.add.frame.as_deref(), Some(FRAME));
    assert_eq!(needs(&rig, "i2"), ["i1"]);
    let told = rig.requests()[0].matches("goes to product first").count();
    assert_eq!(told, 1, "told once, with the request");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_built_before_product_and_what_it_settles_is_whole() {
    let half = json!({ "done": [{ "item": "i1", "evidence": "Outcome: it is sorted" }] });
    let mut rig = rig(vec![
        write("src/a.rs", "a\n"),
        write("notes.md", "what we know\n"),
        list(json!({ "add": { "text": "sort it", "kind": "development" }, "start": "sort it" })),
        list(half),
        settled(),
        write("src/a.rs", "a\n"),
        list(json!({ "done": [{ "item": "i2", "evidence": "user: sort the list" }] })),
        list(json!({ "set": { "item": "i2", "cancel": "it is done" } })),
        Says::Words("Done."),
    ]);
    rig.say("sort the list").await;
    let results = rig.results();
    assert!(results[0].contains("product goes first, and i1 is open"));
    assert!(!results[1].contains("product"), "prose may be written");
    assert!(
        results[2].contains("waits for i1: product settles first"),
        "{}",
        results[2]
    );
    assert_eq!(needs(&rig, "i2"), ["i1"]);
    let missing = "nothing under `Scope:`, `Success:`, `Stories:`, `Journeys:`, `Approach:`";
    assert!(results[3].contains(missing), "{}", results[3]);
    assert!(results[4].contains("i1"), "{}", results[4]);
    assert_eq!(
        std::fs::read_to_string(rig.work.join("src/a.rs")).unwrap(),
        "a\n"
    );
    assert_eq!(item(&rig, "i1").by, Some(Author::Harness));
    assert_eq!(item(&rig, "i1").stage, Stage::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_counts_before_the_change_that_stands_beside_it() {
    let both = vec![("edit", created(&["src/a.rs"])), ("list", at_once())];
    let mut rig = rig(vec![Says::Calls(both), Says::Words("Done.")]);
    rig.say("sort the list").await;
    let results = rig.results().join("\n");
    assert!(!results.contains("product goes first"), "{results}");
    assert!(rig.work.join("src/a.rs").exists());
    assert_eq!(rig.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_came_too_early_is_kept_and_not_written_again() {
    let again = || Says::Call("edit", json!({ "again": true }));
    let change = Says::Call("edit", created(&["src/a.rs", "src/b.rs"]));
    let last = Says::Words("Done.");
    let script = vec![change, again(), list(at_once()), again(), again(), last];
    let mut rig = rig(script);
    rig.say("sort the list").await;
    let results = rig.results();
    let both = "Change src/a.rs; Change src/b.rs: product goes first, and i1 is open";
    for early in &results[..2] {
        assert!(
            early.contains(both) && early.contains("`again: true`"),
            "{early}"
        );
    }
    let items = rig.journal.list(|list| list.items().len());
    assert_eq!(items, 1, "it is said of the item that is open already");
    assert_eq!(item(&rig, "i1").stage, Stage::Verified);
    assert!(
        ["src/a.rs", "src/b.rs"]
            .iter()
            .all(|name| rig.work.join(name).exists())
    );
    let twice = "your last change was not refused";
    assert!(!results[3].contains(twice), "{}", results[3]);
    assert!(results[4].contains(twice), "{}", results[4]);
}

#[tokio::test(flavor = "multi_thread")]
async fn found_wrong_it_is_open_again_and_blocks_what_has_not_begun() {
    let add = json!({ "add": [{ "text": "sort it", "kind": "development" }] });
    let wrong = json!({ "verify": [{ "item": "i1", "ok": false, "shown": "the export too" }] });
    let mut rig = rig(vec![
        list(add),
        settled(),
        list(wrong),
        write("src/a.rs", "a\n"),
        list(json!({ "set": { "item": "i2", "needs": [] } })),
        settled(),
        write("src/a.rs", "a\n"),
        Says::Words("Done."),
    ]);
    rig.say("sort the list").await;
    let results = rig.results();
    assert!(results[2].contains("i1"), "{}", results[2]);
    assert!(results[3].contains("i1 is open"), "{}", results[3]);
    assert_eq!(needs(&rig, "i2"), ["i1"], "nobody takes it off the needs");
    assert!(!results[6].contains("i1 is open"), "{}", results[6]);
    assert_eq!(item(&rig, "i1").stage, Stage::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_problem_has_its_own_and_a_question_needs_none() {
    let first = json!({ "add": { "text": "what", "kind": "product" }, "done": [{ "item": "what", "evidence": FRAME }] });
    let mut rig = rig(vec![
        Says::Words("It is sorted by name."),
        list(first),
        write("src/a.rs", "a\n"),
        Says::Words("Done."),
        write("src/a.rs", "b\n"),
        list(json!({ "done": [{ "item": "i2", "evidence": FRAME }] })),
        write("src/b.rs", "b\n"),
        Says::Words("Done."),
    ]);
    rig.say("how is the list sorted?").await;
    assert_eq!(rig.journal.list(|list| list.items().len()), 0);
    rig.say("sort it by date").await;
    rig.say("and the export").await;
    let results = rig.results();
    assert!(!results[1].contains("product goes first"), "{}", results[1]);
    assert!(results[2].contains("i2 is open"), "{}", results[2]);
    assert!(!results[4].contains("product goes first"), "{}", results[4]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_starts_after_product_and_knows_what_it_settled() {
    let mut rig = rig(vec![
        start(&["src"], &json!({ "kind": "development" })),
        settled(),
        start(&["src"], &json!({ "kind": "development" })),
        Says::Words("It is on its way."),
    ]);
    rig.tell("sort the list");
    let _child = rig.waiting(4).await;
    let results = rig.results();
    assert!(
        results[0].contains("Not begun: product goes first"),
        "{}",
        results[0]
    );
    let posted = rig.posted();
    assert_eq!(posted[0].1["item"]["frame"], FRAME);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_is_product_answers_with_all_of_it() {
    let given = Brief {
        kind: Some(Kind::Product),
        ..brief(&[], None)
    };
    let script = vec![Says::Words("Sort it by date."), Says::Words(FRAME)];
    let mut rig = Rig::born(&[], script, Some(&given));
    rig.say("Outcome: what is wanted").await;
    let first = item(&rig, "i1");
    assert_eq!(first.stage, Stage::Complete, "whoever leads looks at it");
    assert_eq!(first.add.frame.as_deref(), Some(FRAME));
    assert_eq!(rig.requests().len(), 2, "sent back once for the rest");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_wanted_may_be_said_with_the_work_itself() {
    let add = json!({ "add": { "text": "sort it", "kind": "development", "evidence": FRAME } });
    let mut rig = rig(vec![
        list(add),
        write("src/a.rs", "a\n"),
        list(json!({ "set": { "item": "i2", "cancel": "it is done" } })),
        Says::Words("Done."),
    ]);
    rig.say("sort the list").await;
    let results = rig.results();
    assert!(!results[0].contains("No command"), "{}", results[0]);
    assert!(
        results[0].contains("(settled). It is closed"),
        "{}",
        results[0]
    );
    assert!(!results[1].contains("product goes first"), "{}", results[1]);
    let (first, work) = (item(&rig, "i1"), item(&rig, "i2"));
    assert_eq!(first.stage, Stage::Verified);
    assert_eq!(first.add.frame.as_deref(), Some(FRAME));
    assert_eq!(work.add.kind, Some(Kind::Development), "it is still to do");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_check_opens_again_needs_only_that_check() {
    let add = json!({ "add": { "text": "what", "kind": "product", "evidence": FRAME, "check": "test ! -e src/bad" } });
    let mut rig = rig(vec![
        list(add),
        write("src/bad", "a\n"),
        Says::Words("Done."),
        list(json!({ "done": "i1" })),
        Says::Call("shell", json!({ "run": "rm src/bad" })),
        list(json!({ "done": "i1" })),
        Says::Words("Done."),
    ]);
    rig.say("sort the list").await;
    let results = rig.results();
    let still = "i1 is not done: `test ! -e src/bad`";
    assert!(results[2].contains(still), "{}", results[2]);
    assert_eq!(item(&rig, "i1").stage, Stage::Verified);
    assert_eq!(item(&rig, "i1").add.frame.as_deref(), Some(FRAME));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_wanted_waits_for_nobody_to_look_at_it() {
    let judged = |check: &str| json!({ "text": "what", "kind": "product", "evidence": FRAME, "check": check });
    for (added, then) in [
        (judged("user"), None),
        (judged("reader"), None),
        (json!({ "text": "what", "kind": "product" }), Some("user")),
    ] {
        let set = then.map(|check| json!({ "item": "i1", "check": check }));
        let done = then.map(|_| json!({ "item": "i1", "evidence": FRAME }));
        let mut rig = rig(vec![
            list(json!({ "add": added })),
            list(
                json!({ "set": set.into_iter().collect::<Vec<_>>(), "done": done.into_iter().collect::<Vec<_>>() }),
            ),
            write("src/a.rs", "a\n"),
            Says::Words("Done."),
        ]);
        rig.say("sort the list").await;
        assert_eq!(item(&rig, "i1").stage, Stage::Verified);
        assert!(rig.work.join("src/a.rs").exists(), "{:?}", rig.results());
        assert_eq!(rig.journal.now().asks.len(), 0, "nobody is asked");
        let said = rig.results()[0].contains("What the user has to decide you `ask`");
        assert_eq!(said, then.is_none(), "{}", rig.results()[0]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_says_what_product_waits_for() {
    let mut rig = rig(vec![write("src/a.rs", "a\n"), Says::Words("Done.")]);
    let added = Added::new("what").of(Kind::Product);
    let done = ListChange::Done {
        evidence: "frame".into(),
        level: Level::Observed,
        frame: Some(FRAME.into()),
    };
    for change in [ListChange::Add(added), ListChange::Start, done] {
        rig.journal.append(Body::listed("i1", change)).unwrap();
    }
    rig.say("sort the list").await;
    let result = &rig.results()[0];
    assert!(
        result.contains("i1 is complete and not verified"),
        "{result}"
    );
    assert!(!result.contains("say it `done`"), "{result}");
}
