//! That the person has other machines, and what each is. Without it an agent would look for one by
//! itself and go there by ssh, where nobody sees or leads the work.

use std::fmt::Write as _;

use serde_json::{Value, json};

use super::{Fact, Here, differs, words};

/// How work gets to another machine.
const HOW: &str = "Work that this machine is not fit for, or that belongs on another, is for a main agent there, which the user sees and can lead; do not go there by ssh for it. `more` with `use`: `fleet.start` picks the machine by what you say the work needs, takes files of yours along and brings the last words back; `fleet.who` shows what is free now and who is at work; `fleet.tell` writes to one of them.";

/// The other machines of the fleet, without what changes from minute to minute.
pub struct Fleet;

impl Fact for Fleet {
    fn key(&self) -> &'static str {
        "fleet"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        here.machines
            .as_ref()
            .map(|machines| json!(machines.others))
    }

    fn first(&self, now: &Value, here: &Here<'_>) -> String {
        let others = now.as_object().filter(|others| !others.is_empty());
        let (Some(others), Some(machines)) = (others, &here.machines) else {
            return String::new();
        };
        let mut out = format!(
            "The user has several machines. You are on {}. The others:",
            machines.here
        );
        for name in others.keys() {
            let _ = write!(out, "\n- {name}: {}", words(now, name));
        }
        let _ = write!(out, "\n{HOW}");
        out
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        if was.as_object().is_none_or(serde_json::Map::is_empty) {
            return self.first(now, here);
        }
        let (changed, gone) = differs(was, now);
        let mut out: Vec<String> = changed
            .iter()
            .map(|name| format!("The user's machine {name}: {}.", words(now, name)))
            .collect();
        if !gone.is_empty() {
            out.push(format!(
                "No longer among the user's machines: {}.",
                gone.join(", ")
            ));
        }
        out.join("\n")
    }
}
