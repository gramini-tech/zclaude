use serde_json::{Value, json};

use super::super::roster;
use super::*;
use crate::model::disk::GIGABYTE as GB;

/// Three machines: a Mac that is the one asked, a small one with a card of its own, a big shared one.
fn fleet() -> Value {
    let room = |total: u64, free: u64| json!({ "total": total * GB, "free": free * GB });
    let card = |name: &str, total, free| json!([{ "name": name, "memory": room(total, free), "shares": false }]);
    let machine = |label: &str, is: Value| json!({ "id": format!("id-{label}"), "label": label, "me": label == "den", "up": true, "seen_ms": 1, "is": is });
    let den = json!({
        "api": API, "os": "macos", "arch": "aarch64", "cores": 16, "load": 8.0, "room": 9,
        "memory": room(128, 90), "disk": room(2000, 100), "programs": ["git", "xcodebuild"],
        "gpus": [{ "name": "Apple M4 Max", "shares": true }], "teams": [],
    });
    let lab = json!({
        "api": API, "os": "linux", "arch": "x86_64", "cores": 8, "load": 0.5, "room": 4,
        "memory": room(64, 30), "disk": room(8000, 7000), "programs": ["git", "podman"],
        "gpus": card("NVIDIA RTX A6000", 48, 10), "teams": [],
    });
    let hall = json!({
        "api": API, "os": "linux", "arch": "x86_64", "cores": 64, "load": 1.0, "room": 20,
        "memory": room(512, 400), "disk": room(900, 5), "programs": ["git"],
        "gpus": card("NVIDIA H100", 80, 70), "teams": [],
    });
    let mut all =
        json!({ "machines": [machine("den", den), machine("lab", lab), machine("hall", hall)] });
    all["machines"][2]["note"] = json!({ "text": "Ask first.", "shared": true });
    all
}

fn held(id: &str, state: &str, needs: &Value) -> Value {
    let by = json!({ "machine": "id-den", "session": "p", "name": "den/p" });
    json!({
        "opened": {
            "format": 1, "version": "1", "id": id, "root": id, "machine": "x", "cwd": "/w",
            "harness": "native", "begun": { "by": by, "needs": needs },
        },
        "now": { "state": state, "title": "t", "calls": [] },
    })
}

fn chosen(all: &Value, needs: Value) -> Result<Vec<String>, String> {
    let needs: Needs = serde_json::from_value(needs).unwrap();
    let all = roster::of(all);
    let fits = choose(&all, &needs)?;
    Ok(fits.iter().map(|machine| machine.label.clone()).collect())
}

#[test]
fn what_is_needed_has_to_be_there_and_the_rest_decides_the_order() {
    let all = fleet();
    let first =
        |needs: Value| chosen(&all, needs.clone()).map_or_else(|why| why, |fits| fits.join(" "));
    // A card with memory of its own, before a bigger one that others use, before a shared memory.
    assert_eq!(first(json!({ "gpu_gb": 8 })), "lab hall den");
    assert_eq!(first(json!({ "gpu_gb": 24 })), "hall den");
    assert_eq!(first(json!({ "has": ["podman"] })), "lab");
    assert_eq!(first(json!({ "has": ["rtx"], "os": "Linux" })), "lab");
    assert_eq!(first(json!({ "disk_gb": 50, "os": "linux" })), "lab");
    assert_eq!(first(json!({ "cores": 32 })), "hall");
    assert_eq!(first(json!({})), "den lab hall");
    assert_eq!(first(json!({ "machine": "HALL" })), "hall");
}

#[test]
fn where_none_fits_each_says_why() {
    let mut all = fleet();
    all["machines"][0]["up"] = json!(false);
    all["machines"][2]["is"]["api"] = json!(API - 1);
    all["machines"][1]["is"]["teams"] =
        json!([held("0123456789", "working", &json!({ "gpu_gb": 4 }))]);
    let why = chosen(&all, json!({ "gpu_gb": 8 })).unwrap_err();
    for says in [
        "den: asleep or off, last seen",
        "lab: 10 of 48 GB on its NVIDIA RTX A6000 free, 4 GB of it asked for by lab/01234567, not 8",
        "hall: it needs an update",
    ] {
        assert!(why.contains(says), "{why}");
    }
    let why = chosen(&all, json!({ "machine": "attic" })).unwrap_err();
    assert!(
        why.contains("attic") && why.contains("den, lab, hall"),
        "{why}"
    );
    for (needs, says) in [
        (
            json!({ "machine": "lab", "memory_gb": 31 }),
            "30 of 64 GB of memory free, not 31",
        ),
        (json!({ "machine": "lab", "cores": 9 }), "8 cores, not 9"),
        (
            json!({ "machine": "lab", "os": "macos" }),
            "linux, not macos",
        ),
        (
            json!({ "machine": "lab", "has": ["flutter"] }),
            "no flutter",
        ),
    ] {
        let why = chosen(&all, needs).unwrap_err();
        assert!(why.contains(says), "{why}");
    }
}

#[test]
fn what_nobody_knows_is_not_taken_for_enough() {
    let mut all = fleet();
    for machine in all["machines"].as_array_mut().unwrap() {
        machine["is"]["memory"] = Value::Null;
        machine["is"]["disk"] = Value::Null;
        machine["is"]["cores"] = Value::Null;
        machine["is"]["gpus"] = json!([{ "name": "something", "shares": false }]);
    }
    for needs in [
        json!({ "memory_gb": 1 }),
        json!({ "disk_gb": 1 }),
        json!({ "cores": 1 }),
        json!({ "gpu_gb": 1 }),
    ] {
        assert!(chosen(&all, needs.clone()).is_err(), "{needs}");
    }
}

#[test]
fn what_a_session_asked_for_is_taken_until_it_has_ended() {
    let mut all = fleet();
    let needs = json!({ "gpu_gb": 6 });
    let mut first = |state: &str| {
        all["machines"][1]["is"]["teams"] = json!([held("s", state, &needs)]);
        chosen(&all, needs.clone()).unwrap().remove(0)
    };
    assert_eq!(first("idle"), "lab");
    assert_eq!(first("failed"), "lab");
    assert_eq!(first("working"), "hall", "two of them do not fit on it");
    assert_eq!(first("queued"), "hall");
    // Where both would fit, the one that nobody else needs comes first.
    all["machines"][1]["is"]["teams"] = json!([held("s", "working", &json!({ "gpu_gb": 1 }))]);
    all["machines"][2]["note"] = Value::Null;
    assert_eq!(
        chosen(&all, json!({ "gpu_gb": 6 })).unwrap(),
        ["hall", "lab", "den"]
    );
}
