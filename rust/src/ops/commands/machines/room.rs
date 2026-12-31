//! What a machine has room for, in words.

use serde::Deserialize as _;
use serde_json::Value;

use crate::link::facts::Gpu;
use crate::model::disk::Room;

const GIGABYTE: u64 = 1 << 30;

fn free_of(room: Room) -> String {
    let (free, total) = (room.free / GIGABYTE, room.total / GIGABYTE);
    format!("{free} of {total} GB free")
}

/// The graphics cards, each with what is free on it where it has a memory of its own.
fn cards(is: &Value) -> impl Iterator<Item = String> {
    let all = is.get("gpus").map(Vec::<Gpu>::deserialize);
    let all = all.and_then(Result::ok).unwrap_or_default();
    all.into_iter().map(|card| {
        let free = card.memory.map(free_of);
        let free = free.map_or_else(String::new, |free| format!(" with {free}"));
        card.name + &free
    })
}

/// What a machine has room for. What it cannot tell is left out.
pub(super) fn room(is: &Value) -> Vec<String> {
    let number = |at: &str| is.pointer(at).and_then(Value::as_u64);
    let load = is.get("load").and_then(Value::as_f64);
    let mut says = Vec::new();
    match (load, number("/cores")) {
        (Some(load), Some(cores)) => says.push(format!("load {load:.1} on {cores} cores")),
        (None, Some(cores)) => says.push(format!("{cores} cores")),
        _ => {}
    }
    if let (Some(free), Some(total)) = (number("/memory/free"), number("/memory/total")) {
        says.push(format!("memory {}", free_of(Room { total, free })));
    }
    says.extend(cards(is));
    if let Some(room) = number("/room") {
        says.push(match room {
            0 => "room for no more teams".to_owned(),
            1 => "room for 1 more team".to_owned(),
            n => format!("room for {n} more teams"),
        });
    }
    says
}
