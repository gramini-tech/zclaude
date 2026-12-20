use super::*;
use crate::sync::testkit::{golden_json, golden_text, meta, vault_key};

fn stamp(wall: i64, counter: i64, machine: &str) -> Stamp {
    Stamp {
        wall,
        counter,
        machine: machine.to_owned(),
    }
}

#[test]
fn stamps_order_by_wall_then_counter_then_machine() {
    assert!(stamp(2, 0, "a") > stamp(1, 9, "z"));
    assert!(stamp(1, 2, "a") > stamp(1, 1, "z"));
    assert!(stamp(1, 1, "b") > stamp(1, 1, "a"));
    assert_eq!(stamp(1, 1, "a").cmp(&stamp(1, 1, "a")), Ordering::Equal);
}

#[test]
fn the_clock_never_runs_behind_what_it_issued_or_saw() {
    let mut clock = Clock::new("m", None);
    assert_eq!(clock.tick(100), stamp(100, 0, "m"));
    assert_eq!(clock.tick(100), stamp(100, 1, "m"));
    assert_eq!(clock.tick(50), stamp(100, 2, "m"), "a clock set back");
    assert_eq!(clock.tick(200), stamp(200, 0, "m"));
    clock.observe(&stamp(500, 3, "other"));
    assert_eq!(clock.tick(300), stamp(500, 4, "m"), "outranks what it saw");
    clock.observe(&stamp(1, 1, "other"));
    assert_eq!(clock.last().wall, 500);
}

#[test]
fn merge_keeps_the_largest_stamp_per_key_whatever_the_order() {
    let mut a = Journal::empty("a", "A");
    let mut b = Journal::empty("b", "B");
    a.record("k", &json!(1), &stamp(10, 0, "a"));
    b.record("k", &json!(2), &stamp(10, 1, "b"));
    a.record("only-a", &json!("x"), &stamp(1, 0, "a"));
    b.record("gone", &Value::Null, &stamp(5, 0, "b"));
    let forward = merge([&a, &b]);
    let backward = merge([&b, &a]);
    let pick = |view: &[(String, Winner)], key: &str| {
        view.iter()
            .find(|(k, _)| k == key)
            .map(|(_, w)| (w.value.clone(), w.machine.clone()))
    };
    assert_eq!(pick(&forward, "k"), Some((json!(2), "b".into())));
    assert_eq!(pick(&backward, "k"), pick(&forward, "k"));
    assert_eq!(pick(&forward, "gone"), Some((Value::Null, "b".into())));
    assert_eq!(forward.len(), 3);
}

#[test]
fn tombstones_are_forgotten_after_ninety_days_and_values_never() {
    let now = 200 * DAY_MS;
    let mut journal = Journal::empty("m", "L");
    journal.record(
        "old-delete",
        &Value::Null,
        &stamp(now - 91 * DAY_MS, 0, "m"),
    );
    journal.record(
        "new-delete",
        &Value::Null,
        &stamp(now - 89 * DAY_MS, 0, "m"),
    );
    journal.record("old-value", &json!(1), &stamp(now - 365 * DAY_MS, 0, "m"));
    journal.compact(now);
    let keys: Vec<_> = journal.entries.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["new-delete", "old-value"]);
}

#[test]
fn opens_the_journal_node_pushed_and_reads_back_what_it_sealed() {
    let m = meta();
    let machine = m["n1"]["machine"].as_str().unwrap();
    let text = golden_text(&format!("drive/journal-{machine}.json"));
    let journal = open_journal(&text, &vault_key()).unwrap();
    assert_eq!(journal.machine, machine);
    let keys: Vec<_> = journal.entries.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys.len(), 7);
    assert!(
        keys.contains(&"router") && keys.contains(&"profile/work") && keys.contains(&"pin/~/proj")
    );
    // Node wrote its own copy beside the upload: the same bytes.
    assert_eq!(golden_text("n1/sync/journal.json"), text);
    // Rust seals the same content under the same name: Rust and Node both open it.
    let resealed = seal_journal(&journal, &vault_key()).unwrap();
    assert_eq!(open_journal(&resealed, &vault_key()).unwrap(), journal);
}

#[test]
fn a_journal_that_is_not_what_its_file_says_is_refused() {
    let m = meta();
    let machine = m["n1"]["machine"].as_str().unwrap();
    let mut outer = golden_json(&format!("drive/journal-{machine}.json"));
    assert!(
        open_journal(&outer.to_string(), &[1_u8; 32]).is_err(),
        "another vault's key"
    );
    outer["machine"] = json!("someone-else");
    assert!(
        open_journal(&outer.to_string(), &vault_key()).is_err(),
        "sealed under another name"
    );
    assert!(open_journal("not json", &vault_key()).is_err());
}

#[test]
fn a_journal_in_another_version_names_the_way_out() {
    let mut journal = Journal::empty("m", "L").to_value();
    journal["v"] = json!(2);
    let sealed = seal(
        &vault_key(),
        journal.to_string().as_bytes(),
        "journal-m.json",
    )
    .unwrap();
    let outer = json!({ "v": 1, "machine": "m", "sealed": sealed.to_value() });
    let error = open_journal(&outer.to_string(), &vault_key()).unwrap_err();
    assert!(error.to_string().contains("sync off --erase"), "{error}");
}

#[test]
fn an_empty_journal_has_nodes_epoch_stamp() {
    assert_eq!(
        Journal::empty("m", "L").updated_at,
        "1970-01-01T00:00:00.000Z"
    );
}
