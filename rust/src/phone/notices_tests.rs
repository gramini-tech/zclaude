use serde_json::json;

use super::*;

const NOW: i64 = 1_800_000_000_000;

fn deck(up: bool, me: bool, rows: &[Value]) -> Value {
    json!({ "machines": [{ "id": "m1", "label": "lab", "me": me, "up": up, "is": { "teams": rows } }] })
}

fn team(now: &Value) -> Value {
    json!({ "opened": { "id": "s1", "root": "s1", "cwd": "/home/ada/shop" }, "now": now })
}

/// As one without quiet hours is told it.
fn told(deck: &Value) -> Read {
    let mut read = read(deck, &|_| Talk::default(), NOW);
    read.due.retain(|notice| notice.is_news(|came| came, NOW));
    read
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
    let early = told(&deck(true, false, &[asks(10_000)]));
    assert_eq!((early.due.len(), early.next_ms), (0, Some(20_000)));
    assert!(early.so.contains("ask/a1/s1"));
    let late = told(&deck(true, false, &[asks(30_000)]));
    let [notice] = late.due.as_slice() else {
        panic!("{late:?}")
    };
    assert_eq!(notice.title, "shop on lab asks");
    assert_eq!(notice.body, "Drop the old table?");
    assert_eq!(notice.to, "#session/m1/s1");
    assert!(notice.waits);
    let here = told(&deck(true, true, &[asks(30_000)]));
    assert_eq!(
        here.due[0].to, "#session/s1",
        "as the page names a team of its own machine"
    );
}

#[test]
fn a_question_that_waits_for_hours_is_still_told() {
    assert_eq!(
        told(&deck(true, false, &[asks(5 * 3_600_000)])).due.len(),
        1
    );
}

#[test]
fn a_team_that_finished_rings_when_it_has_stood_still_and_not_when_that_is_long_ago() {
    let minute = 60_000;
    let soon = told(&deck(true, false, &[idle(4 * minute)]));
    assert_eq!((soon.due.len(), soon.next_ms), (0, Some(6 * minute)));
    let now = told(&deck(true, false, &[idle(10 * minute)]));
    assert_eq!(now.due[0].title, "shop on lab finished");
    assert_eq!(now.due[0].body, "All 14 checks pass.");
    assert!(!now.due[0].waits);
    assert_eq!(
        told(&deck(true, false, &[idle(61 * minute)])).due,
        [],
        "no news any more"
    );
    assert_eq!(
        told(&deck(true, false, &[idle(26 * 60 * minute)])),
        Read::default(),
        "longer ago than any quiet hours last"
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
        assert_eq!(told(&deck(true, false, &[row])), Read::default(), "{key}");
    }
    let mut member = idle(700_000);
    member["opened"]["root"] = json!("s0");
    assert_eq!(
        told(&deck(true, false, &[member])),
        Read::default(),
        "its lead hears it"
    );
}

#[test]
fn a_failure_rings_with_its_reason() {
    let row = team(
        &json!({ "state": "failed", "fault": { "what": "No account has room." }, "at_ms": NOW - 40_000, "seq": 3 }),
    );
    let read = told(&deck(true, false, &[row]));
    assert_eq!(read.due[0].title, "shop on lab stopped");
    assert_eq!(read.due[0].body, "No account has room.");
    assert!(read.due[0].waits);
}

#[test]
fn a_machine_that_is_away_says_nothing_new_and_takes_nothing_back() {
    let read = told(&deck(false, false, &[asks(60_000)]));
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
    let now = told(&deck(true, false, &[says(0)]));
    assert_eq!(now.due.len(), 1);
    assert_eq!(now.due[0].title, "shop on lab says");
    assert_eq!(now.due[0].key, "rang/11/s1");
    assert_eq!(told(&deck(true, false, &[says(2 * 3_600_000)])).due, []);
}

#[test]
fn what_was_seen_since_rings_no_more_and_a_question_does_until_it_is_answered() {
    let seen = |row: &Value, seen_ms: i64| {
        let talk = |session: &str| {
            assert_eq!(session, "s1");
            Talk {
                seen_ms,
                loud: Loud::All,
            }
        };
        read(&deck(true, false, std::slice::from_ref(row)), &talk, NOW)
            .due
            .len()
    };
    let finished = idle(700_000);
    assert_eq!(seen(&finished, NOW - 700_001), 1);
    assert_eq!(seen(&finished, NOW - 1), 0);
    assert_eq!(seen(&asks(60_000), NOW - 1), 1);
}

#[test]
fn a_conversation_is_as_loud_as_the_person_wants_it() {
    let rings = |row: Value, loud: Loud| {
        let talk = |_: &str| Talk { seen_ms: 0, loud };
        read(&deck(true, false, &[row]), &talk, NOW).due.len()
    };
    let all = |loud| (rings(asks(60_000), loud), rings(idle(700_000), loud));
    assert_eq!(all(Loud::All), (1, 1));
    assert_eq!(all(Loud::Asks), (1, 0));
    assert_eq!(all(Loud::Nothing), (0, 0));
}

#[test]
fn the_person_is_at_a_screen_for_a_minute_after_their_last_sign() {
    let you = |ago: i64| at_a_screen(&json!({ "you": { "ms": NOW - ago, "at": "console" } }), NOW);
    assert_eq!(
        (you(0), you(59_000), you(60_000)),
        (Some(60_000), Some(1_000), None)
    );
    assert_eq!(
        you(-5_000),
        Some(60_000),
        "another machine's clock is ahead"
    );
    assert_eq!(at_a_screen(&json!({ "you": null }), NOW), None);
}
