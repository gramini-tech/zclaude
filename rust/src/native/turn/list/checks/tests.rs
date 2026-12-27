use super::*;
use crate::native::opinion::testkit::Log;
use crate::session::event::Body;
use crate::session::list::Added;

fn item(log: &mut Log, id: &str, added: Added) -> Item {
    log.push(Body::listed(id, ListChange::Add(added)));
    read(log, id)
}

fn read(log: &Log, id: &str) -> Item {
    let glance = crate::session::reading::Glance::of(&log.events);
    glance.list().get(&id.into()).unwrap().clone()
}

fn checked(check: &str, kind: Kind) -> Added {
    Added::new("a part")
        .of(kind)
        .shown_by(How::Run(check.into()))
}

fn verify(log: &mut Log, id: &str) {
    let done = ListChange::Done {
        evidence: "c".into(),
        level: Level::Checked,
    };
    let verified = ListChange::Verify {
        ok: true,
        by: How::Look,
        shown: "seen".into(),
    };
    for change in [done, verified] {
        log.push(Body::listed(id, change));
    }
}

fn commands(log: &Log, items: Vec<(Item, bool)>) -> Vec<(String, Option<bool>)> {
    let all = due(&log.work(), items).into_iter();
    all.map(|one| (one.command, one.known)).collect()
}

#[test]
fn a_line_runs_a_check_where_its_end_is_that_of_the_check() {
    assert!(runs("cargo test a", "cargo test a"));
    assert!(runs("cd rust && cargo test a", "cargo test a"));
    for other in [
        "cargo test ab",
        "cargo test a | tail",
        "xcargo test a",
        "cargo test a; true",
    ] {
        assert!(!runs(other, "cargo test a"), "{other}");
    }
}

#[test]
fn a_check_is_due_once_something_was_done_for_its_item_and_each_is_run_once() {
    let mut log = Log::new();
    let first = item(&mut log, "i1", checked("make a", Kind::Development));
    assert_eq!(
        commands(&log, vec![(first.clone(), true)]),
        [],
        "nothing was done yet"
    );
    log.edit("src/a.rs", Some("a"), "b");
    let second = item(&mut log, "i2", checked("make  a", Kind::Development));
    log.edit("src/b.rs", Some("a"), "b");
    let both = vec![(first.clone(), true), (second, true)];
    assert_eq!(commands(&log, both), [("make a".to_owned(), None)]);
    assert_eq!(
        commands(&log, vec![(first.clone(), false)]),
        [],
        "it is blocked"
    );
    log.shell("make a", 1, "");
    assert_eq!(
        commands(&log, vec![(first.clone(), true)]),
        [("make a".to_owned(), Some(false))]
    );
    log.edit("src/b.rs", Some("b"), "c");
    assert_eq!(
        commands(&log, vec![(first, true)]),
        [("make a".to_owned(), None)]
    );
}

#[test]
fn what_was_verified_is_checked_again_after_a_change_beside_it() {
    let again = |kind: Kind, path: &str| {
        let mut log = Log::new();
        item(&mut log, "i1", checked("make a", kind));
        log.push(Body::listed("i1", ListChange::Start));
        log.edit("src/a.rs", Some("a"), "b");
        verify(&mut log, "i1");
        assert_eq!(commands(&log, vec![(read(&log, "i1"), false)]), []);
        log.edit(path, Some("a"), "b");
        commands(&log, vec![(read(&log, "i1"), false)]).len()
    };
    assert_eq!(again(Kind::Development, "src/b.rs"), 1);
    assert_eq!(again(Kind::Development, "lib/b.rs"), 0, "elsewhere");
    assert_eq!(
        again(Kind::Benchmarking, "src/b.rs"),
        0,
        "a measurement costs"
    );
}

#[test]
fn a_check_that_passes_shows_what_was_begun_and_one_that_was_not_only_alone() {
    let mut log = Log::new();
    let one = item(&mut log, "i1", checked("make", Kind::Development));
    let two = item(&mut log, "i2", checked("make", Kind::Development));
    let of = |items: &[Item]| {
        completed(items)
            .map(|item| item.id.0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(of(std::slice::from_ref(&one)), ["i1"]);
    assert_eq!(of(&[one, two.clone()]), Vec::<String>::new());
    log.push(Body::listed("i1", ListChange::Start));
    assert_eq!(of(&[read(&log, "i1"), two]), ["i1"]);
}
