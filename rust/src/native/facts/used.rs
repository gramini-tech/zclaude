//! What is used up: the window, and the time for the request.

use serde_json::{Value, json};

use super::{Fact, Here};
use crate::native::wake::now_ms;

/// Where a window fills up enough to say so.
const ROOM: [u64; 3] = [90, 75, 50];
/// Where so much of the time is gone that it is said.
const GONE: [u64; 3] = [90, 75, 50];

/// How much of the window is used.
pub(super) struct Room;

impl Fact for Room {
    fn key(&self) -> &'static str {
        crate::session::reading::ROOM
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let used = here.used?;
        ROOM.iter().find(|at| used >= **at).map(|at| json!(at))
    }

    fn first(&self, now: &Value, _: &Here<'_>) -> String {
        let rest = if now.as_u64() == Some(90) {
            " Soon it is folded up: what is only in your head and not in a file, the list or a reply may be lost."
        } else {
            ""
        };
        format!("{now}% of this conversation's window is used.{rest}")
    }

    fn changed(&self, was: &Value, now: &Value, here: &Here<'_>) -> String {
        if now.as_u64() < was.as_u64() {
            return String::new();
        }
        self.first(now, here)
    }
}

/// How much of the time for the request is gone.
pub(super) struct Time;

impl Fact for Time {
    fn key(&self) -> &'static str {
        "limit"
    }

    fn read(&self, here: &Here<'_>) -> Option<Value> {
        let (gone, _) = here.within?.at(now_ms());
        let at = GONE.iter().find(|at| gone >= **at);
        Some(json!(at.unwrap_or(&0)))
    }

    fn first(&self, now: &Value, here: &Here<'_>) -> String {
        let left = here.within.map_or(0, |within| within.at(now_ms()).1);
        if now.as_u64() == Some(0) {
            return format!("There are {left} min for this request.");
        }
        let rest = if now.as_u64() == Some(90) {
            " Leave what works in a valid state now; then go on with what is left."
        } else {
            ""
        };
        format!("{now}% of the time for this request is gone: {left} min are left.{rest}")
    }

    fn changed(&self, _: &Value, now: &Value, here: &Here<'_>) -> String {
        self.first(now, here)
    }
}
