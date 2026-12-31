//! The machines that ask to be let in, as every deck shows them, and the person's answer.

use serde_json::{Value, json};

use super::Links;
use super::gate::KNOCK;

impl Links {
    /// Answer the machine `id` that knocks here. `false`: none does.
    pub(super) fn decide(&self, id: &str, yes: bool) -> bool {
        let asked = self.state().knocks.remove(id);
        asked.is_some_and(|asked| asked.send(yes).is_ok())
    }

    /// Tell the person of a machine that knocks, here or at another one.
    pub(super) fn tell_of(&self, knock: &Value) {
        let of = |name| knock.get(name).and_then(Value::as_str);
        if let (Some(label), Some(digits)) = (of("label"), of("digits")) {
            (self.notify)(&format!(
                "{label} asks to join your fleet and shows {digits}. Answer on any deck, or: cdeck fleet accept {label}"
            ));
        }
    }

    /// The machines that knock anywhere, each with the machine that it knocks at.
    pub(super) fn knocking(&self) -> Vec<Value> {
        let at = self.known().into_iter().map(|(machine, _)| machine);
        let rows = at.flat_map(|at| {
            let rows = self.news.all(&at, KNOCK).into_iter();
            rows.map(move |(id, row)| {
                let of = |name| row.get(name).cloned().unwrap_or_default();
                json!({
                    "id": id, "at": at, "label": of("label"), "digits": of("digits"),
                    "at_ms": of("at_ms"), "until_ms": of("until_ms"),
                })
            })
        });
        rows.collect()
    }
}
