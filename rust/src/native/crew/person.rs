//! An item that only the person can call done: they are asked, and their answer is said of it.

use serde_json::Value;

use crate::native::tools::Cx;
use crate::session::ask::{Ask, Choice, Field, FieldKind, Stops, Want};
use crate::session::event::{Author, Body};
use crate::session::ids::AskId;
use crate::session::list::{How, Item, List, ListChange};

/// Before the item in the id of the question whether it is done: only the person answers that.
pub const DONE: &str = "done.";

/// Ask the person whether `item` is done. Everything else goes on.
pub fn ask(item: &Item, cx: &Cx) -> Result<(), String> {
    let title = format!("Is this done? {}", item.text());
    let choice = |value: &str, help: &str| Choice {
        value: value.to_owned(),
        label: value.to_owned(),
        help: help.to_owned(),
        preview: String::new(),
    };
    let ask = Ask {
        id: AskId(format!("{DONE}{}.{}", item.id, cx.journal.list(List::seq))),
        from: cx.journal.opened().id.clone(),
        about: None,
        why: vec![],
        want: Want::Form {
            fields: vec![Field {
                key: DONE.to_owned(),
                label: title.clone(),
                is: FieldKind::Choice {
                    options: vec![
                        choice("Yes", "it is off the list"),
                        choice("No", "work on it goes on"),
                    ],
                    many: false,
                    free: true,
                },
                required: true,
                now: None,
                help: String::new(),
            }],
        },
        title,
        recommended: None,
        undoable: false,
        stops: Stops::Item(item.id.clone()),
        until_ms: None,
    };
    let asked = cx.journal.append(Body::Asked(ask));
    asked.map(|_| ()).map_err(|error| error.to_string())
}

/// What the person's answer to that says of the item.
pub fn answered(cx: &Cx, ask: &AskId, value: &Value, by: &Author) {
    let item = ask
        .0
        .strip_prefix(DONE)
        .and_then(|rest| rest.rsplit_once('.'));
    let (Some((item, _)), Some(words)) = (item, value.get(DONE).and_then(Value::as_str)) else {
        return;
    };
    let ok = words == "Yes";
    let change = ListChange::Verify {
        ok,
        by: How::User,
        shown: if ok {
            "you said so".to_owned()
        } else {
            words.to_owned()
        },
    };
    if let Err(error) = cx.journal.say_of(&item.into(), change, Some(by.clone())) {
        tracing::warn!(%error, "what the person said of an item changes nothing");
    }
}
