//! What a session is and does, as the state that AG-UI sends whole once and then by its changes.

use serde_json::{Map, Value, json};

use crate::session::options::{Chosen, FOLDERS, TURNS, WITHIN};
use crate::session::reading::{Glance, Reading as _};

pub(super) fn of(glance: &Glance, chosen: &Chosen) -> Value {
    let now = glance.out();
    let moment = glance.list().at(now.at_ms);
    let rows = glance.list().items().iter().map(|item| {
        let mut row = json!(moment.row(item));
        without(&mut row, &["spent_ms"]);
        row
    });
    let rows: Vec<Value> = rows.collect();
    let children = glance.children().iter();
    let children: Map<String, Value> = children
        .map(|(id, child)| (id.to_string(), json!(child)))
        .collect();
    let mut now = json!(now);
    // They change with every event, and every message says its own.
    without(&mut now, &["at_ms", "seq"]);
    json!({
        "opened": glance.opened(),
        "now": now,
        "set": {
            "tier": chosen.tier, "effort": chosen.effort, "mode": chosen.mode,
            TURNS: chosen.turns, FOLDERS: chosen.folders,
            WITHIN: chosen.within.map(|limit| json!({ "min": limit.min, "from_ms": limit.from_ms })),
        },
        "list": rows,
        "children": children,
    })
}

fn without(value: &mut Value, keys: &[&str]) {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|key, _| !keys.contains(&key.as_str()));
    }
}
