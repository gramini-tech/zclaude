//! Which calls of a reply run at the same time.

use super::is_reading;
use crate::native::opinion::checks::stands::only_lints;
use crate::native::opinion::command_of;
use crate::session::event::Call;

/// The calls in the order they are run: neighbours that change nothing in one group, each of the
/// others alone.
pub(super) fn groups(called: Vec<Call>) -> Vec<Vec<Call>> {
    let mut groups: Vec<Vec<Call>> = Vec::new();
    for call in called {
        match groups.last_mut() {
            Some(group) if is_apart(&call) && group.iter().all(is_apart) => group.push(call),
            _ => groups.push(vec![call]),
        }
    }
    groups
}

/// Whether a call may run beside others of its kind: one that reads, or a command that only lints.
fn is_apart(call: &Call) -> bool {
    let is_plain = || {
        let mut keys = ["from", "outside"].into_iter();
        call.name == "shell" && keys.all(|key| call.input.get(key).is_none())
    };
    let lints = || command_of(&call.name, &call.input).is_some_and(only_lints);
    is_reading(call) || (is_plain() && lints())
}
