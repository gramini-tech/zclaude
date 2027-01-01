//! What a session is and does, as the state that AG-UI sends whole once and then by its changes.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::standing::Standing;
use crate::agui::patch::{self, Operation};
use crate::session::event::Opened;
use crate::session::options::{Chosen, FOLDERS, TURNS, WITHIN};
use crate::session::reading::{Glance, Now, Reading as _};

/// The state as it was told last, in the parts that change apart from each other.
#[derive(Debug, Default)]
pub(super) struct Told {
    parts: BTreeMap<&'static str, Value>,
    /// What three of them were made of: they are made again only where that is another.
    opened: Option<Opened>,
    now: Option<Now>,
    set: Option<Chosen>,
}

impl Told {
    /// What is otherwise `now` than it was told, which counts as told from here on.
    pub(super) fn changes(&mut self, now: &Standing) -> Vec<Operation> {
        let mut out = Vec::new();
        let glance = &now.glance;
        if !self.parts.contains_key("opened") || self.opened.as_ref() != glance.opened() {
            self.opened = glance.opened().cloned();
            self.part("opened", json!(self.opened), &mut out);
        }
        let mut of_now = glance.out();
        let rows = rows(glance, of_now.at_ms);
        // They change with every event, and every message says its own.
        (of_now.at_ms, of_now.seq) = (0, 0);
        if self.now.as_ref() != Some(&of_now) {
            self.part("now", without(json!(of_now), &["seq", "at_ms"]), &mut out);
            self.now = Some(of_now);
        }
        if self.set.as_ref() != Some(&now.chosen) {
            self.part("set", set(&now.chosen), &mut out);
            self.set = Some(now.chosen.clone());
        }
        self.part("list", rows, &mut out);
        self.part("children", children(glance), &mut out);
        self.part("turn", (!glance.unanswered().is_empty()).into(), &mut out);
        self.part("held", json!(now.held.names()), &mut out);
        self.part("undone", json!(now.undone), &mut out);
        out
    }

    fn part(&mut self, name: &'static str, value: Value, out: &mut Vec<Operation>) {
        let path = || format!("/{name}");
        match self.parts.get(name) {
            Some(was) if *was == value => return,
            Some(was) => out.extend(patch::between(&path(), was, &value)),
            None => out.push(Operation::Add {
                path: path(),
                value: value.clone(),
            }),
        }
        self.parts.insert(name, value);
    }
}

fn rows(glance: &Glance, at_ms: u64) -> Value {
    let moment = glance.list().at(at_ms);
    let rows = glance.list().items().iter();
    rows.map(|item| without(json!(moment.row(item)), &["spent_ms"]))
        .collect()
}

fn set(chosen: &Chosen) -> Value {
    json!({
        "tier": chosen.tier, "effort": chosen.effort, "mode": chosen.mode,
        TURNS: chosen.turns, FOLDERS: chosen.folders,
        WITHIN: chosen.within.map(|limit| json!({ "min": limit.min, "from_ms": limit.from_ms })),
    })
}

fn children(glance: &Glance) -> Value {
    let children = glance.children().iter();
    let children: Map<String, Value> = children
        .map(|(id, child)| (id.to_string(), json!(child)))
        .collect();
    children.into()
}

fn without(mut value: Value, keys: &[&str]) -> Value {
    if let Some(fields) = value.as_object_mut() {
        for key in keys {
            fields.shift_remove(*key);
        }
    }
    value
}
