//! Which machines there are, which of them have a line to this one, and what each said of itself.

use serde_json::{Map, Value, json};

use super::{Links, own};

impl Links {
    /// This machine's id, once it has one.
    pub(super) fn me(&self) -> Option<String> {
        let state = self.state();
        state.book.as_ref().map(|book| book.me.machine.clone())
    }

    /// Every machine that there is, with when it joined.
    pub(super) fn known(&self) -> Vec<(String, i64)> {
        let state = self.state();
        let all = state.book.iter();
        let all = all.flat_map(|book| std::iter::once(&book.me).chain(&book.peers));
        all.map(|peer| (peer.machine.clone(), peer.joined_ms))
            .collect()
    }

    /// The machines that this one has a line to.
    pub(super) fn up(&self) -> Vec<String> {
        let state = self.state();
        let up = state.lines.iter().filter(|(_, line)| line.is_up());
        let mut up: Vec<String> = up.map(|(machine, _)| machine.clone()).collect();
        up.sort();
        up
    }

    /// A line came or went: everybody is told, and who leads may be another one.
    pub(super) fn line_moved(&self) {
        self.news.say(own::LINES, Some(&json!(self.up())));
        self.moved.send_replace(());
    }

    /// What `machine` last said that it is, with its sessions, the ones active last first.
    pub(super) fn is(&self, machine: &str) -> Value {
        let is = self.news.one(machine, own::IS);
        let mut is = is.map_or_else(Map::new, object);
        let sessions = self.news.all(machine, own::SESSION);
        let mut teams: Vec<Value> = sessions.into_iter().map(|(_, row)| row).collect();
        let active = |row: &Value| row.pointer("/now/at_ms").and_then(Value::as_u64);
        teams.sort_by_key(|row| std::cmp::Reverse(active(row)));
        is.extend([("teams".to_owned(), teams.into())]);
        is.into()
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}
