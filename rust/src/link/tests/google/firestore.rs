//! A Firestore of a browser deck: documents by their path, each as it was written.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::world::{Serves, World, refusal};
use crate::model::testkit::{Answer, Seen};

const ROOT: &str = "projects/p/databases/(default)/documents";

/// The name and the bytes of every file in `documents`.
pub(super) fn files(documents: &BTreeMap<String, Value>) -> Vec<(String, Vec<u8>)> {
    let heads = documents.iter();
    let heads = heads.filter(|(path, _)| path.contains("/files/") && !path.contains("/parts/"));
    let bytes = |of: &Value| {
        let bytes = of["bytes"]["bytesValue"].as_str().unwrap_or_default();
        STANDARD.decode(bytes).unwrap()
    };
    heads
        .map(|(path, head)| {
            let parts = documents.iter();
            let parts = parts.filter(|(of, _)| of.starts_with(&format!("{path}/parts/")));
            let parts = parts.flat_map(|(_, part)| bytes(part));
            let name = head["name"]["stringValue"].as_str().unwrap();
            let all = bytes(head).into_iter().chain(parts);
            (name.to_owned(), all.collect())
        })
        .collect()
}

impl World {
    /// Whether the sign-in that is the `n`th still counts.
    pub(super) fn counts(&self, n: u64) -> bool {
        let since = self.documents.get(&format!("{ROOT}/people/u"));
        let since = since.map_or("0", |is| is["since"]["integerValue"].as_str().unwrap());
        n >= since.parse().unwrap()
    }
}

fn document(path: &str, fields: &Value) -> Value {
    json!({ "name": path, "fields": fields, "createTime": "2020-01-01T00:00:00.123456Z" })
}

fn commit(world: &mut World, seen: &Seen) -> Answer {
    let asked: Value = serde_json::from_slice(&seen.bytes).unwrap();
    let writes = asked["writes"].as_array().unwrap();
    for write in writes {
        let is_there = write["update"]["name"]
            .as_str()
            .map(|path| world.documents.contains_key(path));
        match (write["currentDocument"]["exists"].as_bool(), is_there) {
            (Some(false), Some(true)) => return refusal(409, "ALREADY_EXISTS", "it is there"),
            (Some(true), Some(false)) => return refusal(404, "NOT_FOUND", "it is not there"),
            _ => {}
        }
    }
    for write in writes {
        if let Some(path) = write["delete"].as_str() {
            assert!(!path.contains("/files/claim-"), "the rules refuse that");
            world.documents.remove(path);
            continue;
        }
        let path = write["update"]["name"].as_str().unwrap().to_owned();
        let mut fields = write["update"]["fields"].clone();
        if write["updateMask"].is_object() {
            fields["name"] = world.documents[&path]["name"].clone();
        }
        world.documents.insert(path, fields);
    }
    Answer::ok(&json!({}))
}

/// The documents that lie right under `folder`.
fn under(world: &World, folder: &str, is_wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
    let start = format!("{folder}/");
    let is_in = |path: &str| {
        path.strip_prefix(&start)
            .is_some_and(|rest| !rest.contains('/'))
    };
    let all = world.documents.iter();
    let all = all.filter(|(path, fields)| is_in(path) && is_wanted(fields));
    all.map(|(path, fields)| document(path, fields)).collect()
}

pub(super) fn answers(world: &mut World, seen: &Seen) -> Answer {
    let by = seen
        .header("authorization")
        .unwrap()
        .strip_prefix("Bearer t-");
    if !world.counts(by.unwrap().parse().unwrap()) {
        return refusal(
            403,
            "PERMISSION_DENIED",
            "Missing or insufficient permissions.",
        );
    }
    if world.serves == Serves::NoMore {
        return refusal(429, "RESOURCE_EXHAUSTED", "Quota exceeded.");
    }
    let path = seen.path().strip_prefix("/v1/").unwrap();
    if path.ends_with(":commit") {
        return commit(world, seen);
    }
    if let Some(folder) = path.strip_suffix(":runQuery") {
        let asked: Value = serde_json::from_slice(&seen.bytes).unwrap();
        let name = &asked["structuredQuery"]["where"]["fieldFilter"]["value"];
        let found = under(world, &format!("{folder}/files"), |fields| {
            fields["name"] == *name
        });
        let rows = found.into_iter().map(|one| json!({ "document": one }));
        return Answer::ok(&json!(rows.collect::<Vec<_>>()));
    }
    if path.ends_with("/fleets") {
        return Answer::ok(&json!({ "documents": under(world, path, |_| true) }));
    }
    let found = world.documents.get(path);
    found.map_or_else(
        || refusal(404, "NOT_FOUND", "it is not there"),
        |fields| Answer::ok(&document(path, fields)),
    )
}
