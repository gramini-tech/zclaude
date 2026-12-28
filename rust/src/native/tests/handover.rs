//! What a model is told by how strong it is, and the hand-over to a weaker one that finishes.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// The tier of each request of the session's own.
fn tiers(rig: &Rig) -> Vec<String> {
    let requests = rig.requests();
    let model = |body: &String| {
        let request: Value = serde_json::from_str(body).unwrap();
        request["model"].as_str().unwrap().to_owned()
    };
    requests.iter().map(model).collect()
}

fn check(name: &str) -> Says {
    Says::Call("shell", json!({ "run": format!("{name}/test.sh") }))
}

fn edit(text: &str) -> Says {
    write("a.txt", text)
}

/// A session with one test that passes and one that fails, and `finish` as the tier that finishes.
fn rig(script: Vec<Says>, finish: &str) -> Rig {
    let mut rig = Rig::new(script);
    for (name, code) in [("good", 0), ("bad", 1)] {
        let folder = rig.work.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("test.sh");
        std::fs::write(&script, format!("#!/bin/sh\nexit {code}\n")).unwrap();
        std::fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();
    }
    rig.set(&[("finish", json!(finish))]);
    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn a_weaker_model_finishes_and_each_message_begins_with_the_first() {
    let script = vec![
        check("good"),
        edit("one\n"),
        check("bad"),
        edit("two\n"),
        check("bad"),
        edit("three\n"),
        check("bad"),
        edit("four\n"),
        check("bad"),
        check("good"),
        Says::Words("Done."),
        Says::Words("It is."),
    ];
    let mut rig = rig(script, "T3");
    rig.say("change it").await;
    assert_eq!(tiers(&rig)[..3], ["T2"; 3]);
    assert_eq!(tiers(&rig)[3..9], ["T3"; 6]);
    assert_eq!(tiers(&rig)[9..], ["T2"; 2], "given back");
    let before = tiers(&rig).len();
    rig.say("is it changed?").await;
    assert_eq!(tiers(&rig)[before..], ["T2"]);
    let requests = rig.requests();
    assert!(!requests.iter().any(|body| body.contains("finisher")));
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_finishes_thinks_as_hard_as_it_is_set_to_and_nobody_else_does() {
    for (own, expected) in [
        (Some("high"), ["low", "low", "high"]),
        (None, ["low", "low", "low"]),
    ] {
        let script = vec![edit("one\n"), check("good"), Says::Words("Done.")];
        let mut rig = rig(script, "T3");
        let own = own.map(|effort| ("finish_effort", json!(effort)));
        let set: Vec<_> = [("effort", json!("low"))].into_iter().chain(own).collect();
        rig.set(&set);
        rig.say("change it").await;
        let requests = rig.requests();
        let efforts = requests.iter().map(|body| {
            let request: Value = serde_json::from_str(body).unwrap();
            request["output_config"]["effort"].clone()
        });
        assert_eq!(efforts.take(3).collect::<Vec<_>>(), expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_weaker_model_finishes() {
    for finish in ["T1", "T2"] {
        let script = vec![edit("one\n"), check("good"), Says::Words("Done.")];
        let mut rig = rig(script, finish);
        rig.say("change it").await;
        assert!(tiers(&rig).iter().all(|tier| tier == "T2"), "{finish}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strong_model_is_not_told_how_to_go_about_it() {
    let item =
        json!({ "add": { "text": "change it", "kind": "development" }, "start": "change it" });
    for (tier, is_told) in [("T2", false), ("T3", true)] {
        let script = vec![Says::Call("list", item.clone()), edit("one\n")];
        let mut rig = Rig::new(script);
        rig.set(&[("tier", json!(tier))]);
        rig.say("change it").await;
        let last = rig.requests().pop().unwrap();
        for words in ["In hand: i1", "# How to go about it", "`add` every point"] {
            assert_eq!(last.contains(words), is_told, "{tier}: {words}");
        }
        assert!(last.contains("# How to work"));
    }
}
