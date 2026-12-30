use std::collections::BTreeMap;

use serde_json::json;

use super::{News, Row, Upto};

fn want(by: &News, machine: &str) -> BTreeMap<String, Upto> {
    let have = by.have(&[machine.to_owned()]);
    have.into_iter()
        .map(|seen| (seen.machine, (seen.born, seen.n)))
        .collect()
}

/// All that `by` lacks of `machine` and `from` has, a message after another.
fn pass(from: &News, by: &News, machine: &str) -> usize {
    let mut upto = want(by, machine);
    let mut count = 0;
    loop {
        let rows = from.newer(&mut upto);
        if rows.is_empty() {
            return count;
        }
        count += rows.len();
        by.take(rows);
    }
}

#[test]
fn news_reaches_a_third_machine_and_only_what_is_missing_is_sent() {
    let (a, b, c) = (News::new("a", 1), News::new("b", 1), News::new("c", 1));
    a.say("is", Some(&json!({ "cores": 8 })));
    a.say("session/1", Some(&json!("idle")));
    assert_eq!((pass(&a, &b, "a"), pass(&b, &c, "a")), (2, 2));
    a.say("session/1", Some(&json!("idle")));
    assert_eq!(pass(&a, &b, "a"), 0, "that was said already");
    a.say("session/1", Some(&json!("working")));
    a.say("session/2", Some(&json!("idle")));
    a.say("session/1", None);
    assert_eq!(pass(&a, &b, "a"), 2, "the last word on each");
    pass(&b, &c, "a");
    assert_eq!(c.all("a", "session/"), [("2".to_owned(), json!("idle"))]);
    assert_eq!(c.one("a", "is"), Some(json!({ "cores": 8 })));

    // An old row that comes late changes nothing, nor does what others say of this machine.
    let late = Row {
        machine: "a".into(),
        born: 1,
        n: 1,
        what: "is".into(),
        value: "0".into(),
    };
    assert!(c.take(vec![late.clone()]).is_empty());
    a.take(vec![Row { n: 99, ..late }]);
    assert_eq!(a.one("a", "is"), Some(json!({ "cores": 8 })));
}

#[test]
fn another_start_of_a_daemon_ends_what_the_last_one_said_also_when_its_clock_went_back() {
    let (b, first) = (News::new("b", 1), News::new("a", 50));
    first.say("session/1", Some(&json!("working")));
    pass(&first, &b, "a");
    let second = News::new("a", 20);
    second.say("is", Some(&json!(2)));
    assert_eq!(pass(&second, &b, "a"), 0, "it counts as older");
    let seen = b.have(&["a".to_owned()]);
    for seen in &seen {
        second.outlive(seen);
    }
    assert_eq!(pass(&second, &b, "a"), 1);
    assert_eq!(b.all("a", ""), [("is".to_owned(), json!(2))]);
}

#[test]
fn much_goes_in_several_messages_and_nothing_is_left_out() {
    let (a, b) = (News::new("a", 1), News::new("b", 1));
    let long = json!("x".repeat(400_000));
    for n in 0..9 {
        a.say(&format!("session/{n}"), Some(&long));
    }
    let first = a.newer(&mut want(&b, "a"));
    assert!(first.len() < 5, "{} at once", first.len());
    assert_eq!(pass(&a, &b, "a"), 9);
    assert_eq!(b.all("a", "session/").len(), 9);
}
