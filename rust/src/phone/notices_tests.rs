use serde_json::json;

use super::*;

const NOW: i64 = 1_800_000_000_000;

fn deck(up: bool, me: bool, rows: &[Value]) -> Value {
    json!({ "machines": [{ "id": "m1", "label": "lab", "me": me, "up": up, "is": { "teams": rows } }] })
}

fn team(now: &Value) -> Value {
    json!({ "opened": { "id": "s1", "root": "s1", "cwd": "/home/ada/shop" }, "now": now })
}

fn asks(age: i64) -> Value {
    team(&json!({
        "state": "waiting", "at_ms": NOW - age, "seq": 7,
        "asks": [{ "id": "a1", "title": "Drop the old table?", "at_ms": NOW - age }],
    }))
}

fn idle(age: i64) -> Value {
    team(
        &json!({ "state": "idle", "last": "All 14 checks pass.", "at_ms": NOW - age, "seq": 9, "wakes_ms": null, "children": 0 }),
    )
}

#[test]
fn a_question_rings_once_it_has_waited_half_a_minute() {
    let early = read(&deck(true, false, &[asks(10_000)]), NOW);
    assert_eq!((early.due.len(), early.next_ms), (0, Some(20_000)));
    assert!(early.so.contains("ask/a1/s1"));
    let late = read(&deck(true, false, &[asks(30_000)]), NOW);
    let [notice] = late.due.as_slice() else {
        panic!("{late:?}")
    };
    assert_eq!(notice.title, "shop on lab asks");
    assert_eq!(notice.body, "Drop the old table?");
    assert_eq!(notice.to, "#session/m1/s1");
    assert!(notice.waits);
    let here = read(&deck(true, true, &[asks(30_000)]), NOW);
    assert_eq!(
        here.due[0].to, "#session/s1",
        "as the page names a team of its own machine"
    );
}

#[test]
fn a_question_that_waits_for_hours_is_still_told() {
    assert_eq!(
        read(&deck(true, false, &[asks(5 * 3_600_000)]), NOW)
            .due
            .len(),
        1
    );
}

#[test]
fn a_team_that_finished_rings_when_it_has_stood_still_and_not_when_that_is_long_ago() {
    let minute = 60_000;
    let soon = read(&deck(true, false, &[idle(4 * minute)]), NOW);
    assert_eq!((soon.due.len(), soon.next_ms), (0, Some(6 * minute)));
    let now = read(&deck(true, false, &[idle(10 * minute)]), NOW);
    assert_eq!(now.due[0].title, "shop on lab finished");
    assert_eq!(now.due[0].body, "All 14 checks pass.");
    assert!(!now.due[0].waits);
    assert_eq!(
        read(&deck(true, false, &[idle(61 * minute)]), NOW),
        Read::default()
    );
}

#[test]
fn a_team_that_goes_on_by_itself_has_not_finished() {
    for (key, value) in [
        ("wakes_ms", json!(NOW + 60_000)),
        ("children", json!(2)),
        ("last", json!("")),
        ("state", json!("working")),
        ("state", json!("closed")),
    ] {
        let mut row = idle(700_000);
        row["now"][key] = value;
        assert_eq!(
            read(&deck(true, false, &[row]), NOW),
            Read::default(),
            "{key}"
        );
    }
    let mut member = idle(700_000);
    member["opened"]["root"] = json!("s0");
    assert_eq!(
        read(&deck(true, false, &[member]), NOW),
        Read::default(),
        "its lead hears it"
    );
}

#[test]
fn a_failure_rings_with_its_reason() {
    let row = team(
        &json!({ "state": "failed", "fault": { "what": "No account has room." }, "at_ms": NOW - 40_000, "seq": 3 }),
    );
    let read = read(&deck(true, false, &[row]), NOW);
    assert_eq!(read.due[0].title, "shop on lab stopped");
    assert_eq!(read.due[0].body, "No account has room.");
    assert!(read.due[0].waits);
}

#[test]
fn a_machine_that_is_away_says_nothing_new_and_takes_nothing_back() {
    let read = read(&deck(false, false, &[asks(60_000)]), NOW);
    assert!(read.due.is_empty() && read.next_ms.is_none());
    assert!(
        read.so.contains("ask/a1/s1"),
        "so it is not told again when it is back"
    );
}

#[test]
fn what_a_team_wants_you_to_know_rings_at_once_and_an_hour_later_no_more() {
    let says = |age: i64| {
        team(&json!({
            "state": "working", "at_ms": NOW, "seq": 12,
            "rang": { "text": "The import is through.", "at_ms": NOW - age, "seq": 11 },
        }))
    };
    let now = read(&deck(true, false, &[says(0)]), NOW);
    assert_eq!(now.due.len(), 1);
    assert_eq!(now.due[0].title, "shop on lab says");
    assert_eq!(now.due[0].key, "rang/11/s1");
    assert_eq!(
        read(&deck(true, false, &[says(2 * 3_600_000)]), NOW).due,
        []
    );
}
