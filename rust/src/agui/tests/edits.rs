//! What a program changes by sending the state back.

use serde_json::{Value, json};

use super::read;
use crate::agui::edits::{SINCE, edits};
use crate::agui::tell::Teller;
use crate::session::list::List;

const LOG: &str = r#"{"seq":1,"at_ms":1,"event":"opened","format":1,"version":"1","id":"s","root":"s","machine":"den","cwd":"/w","harness":"native","tier":"T2"}
{"seq":2,"at_ms":2,"event":"listed","item":"i1","change":{"do":"add","text":"one"}}
{"seq":3,"at_ms":3,"event":"listed","item":"i2","change":{"do":"add","text":"two"}}
{"seq":4,"at_ms":4,"event":"listed","item":"i3","change":{"do":"add","text":"three"}}
{"seq":5,"at_ms":5,"event":"set","values":{"mode":"plan","within":30,"folders":"/a\n/b"}}"#;

/// What comes of the state after `edit`: the orders by name, and how much was left out.
fn sent(edit: impl FnOnce(&mut Value)) -> (Vec<(String, Value)>, usize) {
    let mut teller = Teller::of(&"s".into());
    for event in read(LOG) {
        teller.event(&event, &Vec::new);
    }
    let now = super::screen(teller.take());
    let mut theirs = now.state().clone();
    edit(&mut theirs);
    let list: &List = teller.list();
    let edits = edits(&theirs, now.state(), list);
    let orders = edits.orders.into_iter();
    let orders = orders.map(|(name, what)| (name, json!(what)));
    (orders.collect(), edits.left_out.len())
}

fn rows(state: &mut Value) -> &mut Vec<Value> {
    state["list"].as_array_mut().unwrap()
}

#[test]
fn a_state_that_comes_back_as_it_was_changes_nothing() {
    assert_eq!(sent(|_| {}), (vec![], 0));
    assert_eq!(sent(|state| *state = Value::Null), (vec![], 0));
    assert_eq!(sent(|state| *state = json!({})), (vec![], 0));
    // What is, is nobody's to change.
    assert_eq!(
        sent(|state| state["now"] = json!({ "state": "idle" })),
        (vec![], 0)
    );
}

#[test]
fn what_is_otherwise_in_the_list_is_what_is_ordered() {
    let (orders, _) = sent(|state| rows(state)[1]["text"] = json!("two and a half"));
    let change = json!({ "do": "set", "text": "two and a half" });
    let text = json!({ "do": "list", "item": "i2", "change": change });
    assert_eq!(orders, [("list.i2.text".to_owned(), text)]);

    // One that was dragged is the only one that moves, whichever way it went.
    let place = |orders: &[(String, Value)]| {
        let places = orders
            .iter()
            .map(|(name, what)| (name.clone(), what["change"]["before"].clone()));
        places.collect::<Vec<_>>()
    };
    let (down, _) = sent(|state| rows(state).rotate_left(1));
    assert_eq!(place(&down), [("list.i1.place".to_owned(), json!("last"))]);
    let (up, _) = sent(|state| rows(state).rotate_right(1));
    assert_eq!(place(&up), [("list.i3.place".to_owned(), json!("i1"))]);

    let (orders, _) = sent(|state| {
        rows(state).remove(0);
        rows(state).push(json!({ "text": "four" }));
    });
    let names: Vec<&str> = orders.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["list.2.add", "list.i1.cancel"]);
    assert_eq!(orders[0].1["change"]["text"], "four");
}

#[test]
fn a_setting_is_ordered_as_orders_have_it() {
    let (orders, left_out) = sent(|state| {
        state["set"]["mode"] = json!("edit");
        state["set"]["within"]["min"] = json!(60);
        state["set"]["folders"] = json!(["/a"]);
    });
    let values: Vec<&Value> = orders.iter().map(|(_, what)| &what["values"]).collect();
    let wanted = [
        json!({ "folders": "/a" }),
        json!({ "mode": "edit" }),
        json!({ "within": 60 }),
    ];
    assert_eq!(values.len(), 3);
    assert!(wanted.iter().all(|one| values.contains(&one)), "{values:?}");
    assert_eq!(left_out, 0);
}

#[test]
fn what_cannot_be_changed_so_is_named() {
    assert_eq!(
        sent(|state| rows(state)[0]["check"] = json!("ls")),
        (vec![], 1)
    );
    assert_eq!(
        sent(|state| rows(state).push(json!({ "text": 3 }))),
        (vec![], 1)
    );
    // An older state differs without anybody having wished it.
    let old = |state: &mut Value| {
        state[SINCE] = json!(4);
        rows(state).remove(0);
    };
    assert_eq!(sent(old), (vec![], 1));
}
