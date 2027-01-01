use serde_json::json;

use super::*;
use crate::model::dice::Dice;

const DAY: i64 = 86_400_000;

fn login(sign_in: i64, renewed: u64) -> Value {
    let login = Login {
        grant: json!({ "refreshToken": format!("{sign_in}-{renewed}") }),
        until_ms: 0,
        from_ms: 0,
        sign_in,
        renewed,
        claim: None,
        came_by: None,
        ended: None,
    };
    serde_json::to_value(login).unwrap()
}

fn one(key: Key, value: Option<Value>, by: &str, at: i64) -> Entries {
    let value = value.map(Secret);
    let by = by.to_owned();
    Entries([(key, Entry { at, by, value })].into())
}

fn both(one: &Entries, other: &Entries) -> Entries {
    let mut out = one.clone();
    out.merge(other.clone());
    out
}

#[test]
fn copies_give_the_same_together_whichever_way_round() {
    let mut dice = Dice(1);
    let mut any = || {
        let mut all = Entries::default();
        for _ in 0..dice.below(6) {
            let (at, by) = (dice.below(4), ["a", "b"][dice.one_of(2)]);
            let is_login = dice.below(2) == 0;
            let value = match (dice.below(3), is_login) {
                (0, _) => None,
                (n, true) => Some(login(dice.below(4), n.cast_unsigned())),
                (n, false) => Some(json!(n)),
            };
            let name = dice.below(2).to_string();
            let kind = if is_login { Kind::Login } else { Kind::Var };
            all.merge(one(kind.of(name), value, by, at));
        }
        all
    };
    for _ in 0..2_000 {
        let (a, b, c) = (any(), any(), any());
        assert_eq!(both(&a, &b), both(&b, &a));
        assert_eq!(both(&both(&a, &b), &c), both(&a, &both(&b, &c)));
        assert_eq!(both(&a, &a), a);
        let rest = a.beyond(&b);
        assert_eq!(
            both(&b, &rest),
            both(&a, &b),
            "what is beyond is all that is missing"
        );
    }
}

#[test]
fn what_was_deleted_stays_deleted_for_a_member_that_was_away_for_400_days() {
    let key = Kind::Profile.of("work");
    let away = one(
        key.clone(),
        Some(json!({ "provider": "zai" })),
        "laptop",
        DAY,
    );
    let mut here = away.clone();
    here.put(key.clone(), None, "desk", 2 * DAY);
    here.put(
        Kind::Active.alone(),
        Some(json!("other")),
        "desk",
        400 * DAY,
    );
    let after = both(&away, &here);
    assert_eq!(after, both(&here, &away));
    assert!(after.get::<Value>(&key).is_none() && after.0.contains_key(&key));
}

#[test]
fn of_two_logins_the_later_wins_whatever_the_stamps_say() {
    let key = Kind::Login.of("work");
    let renewed = one(key.clone(), Some(login(DAY, 5)), "slow", 1);
    let used = one(key.clone(), Some(login(DAY, 4)), "fast", 900 * DAY);
    assert_eq!(both(&renewed, &used), renewed);
    // A new sign-in counts from nothing again.
    let anew = one(key.clone(), Some(login(2 * DAY, 0)), "slow", 2);
    assert_eq!(both(&anew, &renewed), anew);
    // A deletion holds against a renewal by a machine that did not know of it, not a new sign-in.
    let mut gone = renewed.clone();
    gone.put(key.clone(), None, "desk", 3);
    let late = one(key.clone(), Some(login(DAY, 6)), "away", 5 * DAY);
    assert_eq!(both(&gone, &late), gone);
    let again = one(key, Some(login(3 * DAY, 0)), "desk", 3 * DAY);
    assert_eq!(both(&gone, &again), again);
}

#[test]
fn a_clock_that_is_a_year_ahead_wins_once_and_not_for_a_year() {
    let key = Kind::Var.of("TOKEN");
    let now = 1_000 * DAY;
    let held = one(key.clone(), Some(json!("old")), "desk", now - DAY);
    let mut change = one(key.clone(), Some(json!("new")), "ahead", now + 365 * DAY);
    change.tame(&held, now);
    let mut all = both(&held, &change);
    assert_eq!(all.get::<String>(&key).as_deref(), Some("new"));
    all.put(key.clone(), Some(json!("newer")), "desk", now + 1);
    assert_eq!(all.0[&key].at, now + 1);
    // A leader whose clock is 20 minutes slow does not undo a deletion either.
    let mut gone = held.clone();
    gone.put(key.clone(), None, "desk", now);
    gone.tame(&held, now - 20 * 60_000);
    assert!(both(&held, &gone).get::<String>(&key).is_none());
}

#[test]
fn a_key_is_read_as_it_is_written_and_one_of_a_later_version_passes() {
    for (kind, text) in NAMED {
        let key = kind.of("a/b");
        assert_eq!(key.to_string(), format!("{text}/a/b"));
        assert_eq!(Key::from(key.to_string()), key);
        assert_eq!(Key::from(kind.alone().to_string()), kind.alone());
    }
    let text =
        r#"{"router":{"at":1,"by":"a","value":{}},"wish/list":{"at":2,"by":"b","value":[1]}}"#;
    let read: Entries = serde_json::from_str(text).unwrap();
    let written: Value = serde_json::to_value(&read).unwrap();
    assert_eq!(written, serde_json::from_str::<Value>(text).unwrap());
    assert!(!format!("{read:?}").contains("[1]"), "a value never prints");
}

#[test]
fn those_of_one_kind_are_found_without_their_neighbours() {
    let mut all = Entries::default();
    for (kind, name) in [
        (Kind::Login, "b"),
        (Kind::Login, "a"),
        (Kind::YearToken, "a"),
        (Kind::Profile, "z"),
    ] {
        all.put(kind.of(name), Some(json!(name)), "desk", 1);
    }
    all.put(Kind::Login.of("c"), None, "desk", 1);
    let names: Vec<&str> = all
        .all::<Value>(Kind::Login)
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["a", "b"]);
}
