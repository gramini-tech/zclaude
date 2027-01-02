//! A Google Drive: files by their id, each with its name.

use serde_json::{Value, json};

use super::world::{Serves, World};
use crate::model::testkit::{Answer, Seen};

/// What Drive makes of an upload: what is said of the file, and the file.
fn uploaded(seen: &Seen) -> (Value, Vec<u8>) {
    let mark = seen.header("content-type").unwrap().split_once("boundary=");
    let end = format!("\r\n--{}", mark.unwrap().1);
    let after = |bytes: &[u8], part: &[u8]| {
        let mut windows = bytes.windows(part.len());
        let at = windows.position(|window| window == part).unwrap();
        (bytes[..at].to_vec(), bytes[at + part.len()..].to_vec())
    };
    let (_, rest) = after(&seen.bytes, b"\r\n\r\n");
    let (about, rest) = after(&rest, end.as_bytes());
    let (_, rest) = after(&rest, b"\r\n\r\n");
    let (file, _) = after(&rest, end.as_bytes());
    (serde_json::from_slice(&about).unwrap(), file)
}

/// A new file, unless there is one of its name.
fn made(world: &mut World, seen: &Seen) -> Answer {
    let (about, text) = uploaded(seen);
    let part = |of: &str| about[of].as_str().unwrap().to_owned();
    if world.drive.contains_key(&part("id")) {
        return Answer::status(409, "{}");
    }
    world.drive.insert(part("id"), (part("name"), text));
    Answer::ok(&json!({}))
}

fn listed(world: &World, seen: &Seen) -> Answer {
    let asked = seen.query("q").unwrap();
    let is = |(_, (name, _)): &(&String, &(String, Vec<u8>))| asked == format!("name = '{name}'");
    let found = world.drive.iter().filter(is);
    let found: Vec<Value> = found.map(|(id, _)| json!({ "id": id })).collect();
    Answer::ok(&json!({ "files": found }))
}

fn full() -> Answer {
    let why = json!([{ "reason": "storageQuotaExceeded" }]);
    let said = json!({ "error": { "message": "No room.", "errors": why } });
    Answer::status(403, &said.to_string())
}

/// What is there under `id`: the file itself, or when it was made.
fn read(world: &World, seen: &Seen, id: &str) -> Answer {
    let Some((_, file)) = world.drive.get(id) else {
        return Answer::status(404, "{}");
    };
    if seen.query("alt").is_some() {
        return Answer::bytes(200, file.clone());
    }
    Answer::ok(&json!({ "createdTime": "2020-01-01T00:00:00.000Z" }))
}

fn changed(world: &mut World, seen: &Seen, id: &str) -> Answer {
    let Some((_, file)) = world.drive.get_mut(id) else {
        return Answer::status(404, "{}");
    };
    file.clone_from(&seen.bytes);
    Answer::ok(&json!({}))
}

pub(super) fn answers(world: &mut World, seen: &Seen) -> Answer {
    if world.serves == Serves::NoMore {
        return full();
    }
    let id = seen.path().rsplit('/').next().unwrap().to_owned();
    match (&*seen.method, &*id) {
        ("GET", "generateIds") => {
            world.ids += 1;
            Answer::ok(&json!({ "ids": [format!("id{}", world.ids)] }))
        }
        ("POST", _) => made(world, seen),
        ("GET", "files") => listed(world, seen),
        ("PATCH", _) => changed(world, seen, &id),
        ("DELETE", _) => {
            world.drive.remove(&id);
            Answer::ok(&json!({}))
        }
        ("GET", _) => read(world, seen, &id),
        other => unreachable!("{other:?}"),
    }
}
