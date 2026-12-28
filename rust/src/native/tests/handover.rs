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

/// The effort of each request.
fn efforts(rig: &Rig) -> Vec<Value> {
    let requests = rig.requests();
    let effort = |body: &String| {
        let request: Value = serde_json::from_str(body).unwrap();
        request["output_config"]["effort"].clone()
    };
    requests.iter().map(effort).collect()
}

/// A session of a person who has set nothing, with one test that passes and one that fails.
fn rig(script: Vec<Says>) -> Rig {
    let rig = Rig::with(&[("claude/settings.json", &json!({}))], script);
    for (name, code) in [("good", 0), ("bad", 1)] {
        let folder = rig.work.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("test.sh");
        std::fs::write(&script, format!("#!/bin/sh\nexit {code}\n")).unwrap();
        std::fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();
    }
    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_decided_and_judged_at_high_effort_and_written_at_medium() {
    let script = vec![
        check("good"),
        edit("one\n"),
        check("good"),
        Says::Words("Done."),
        Says::Words("It is right."),
        Says::Words("Yes."),
    ];
    let mut rig = rig(script);
    rig.say("change it").await;
    assert_eq!(efforts(&rig), ["high", "high", "medium", "medium", "high"]);
    assert!(tiers(&rig).iter().all(|tier| tier == "T2"));
    let requests = rig.requests();
    assert!(requests[4].contains("now it is judged") && !requests[3].contains("now it is judged"));
    rig.say("is it changed?").await;
    assert_eq!(
        efforts(&rig)[5..],
        ["high"],
        "nothing is written for a question"
    );
    assert!(!rig.requests()[5].contains("\"writer\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_product_settles_is_decided_before_the_first_change() {
    let frame = "Outcome: a. Scope: b. Success: c. Stories: d. Journeys: e. Approach: f.";
    let item = json!({ "text": "Settle it", "kind": "product", "evidence": frame });
    let script = vec![
        Says::Call("list", json!({ "add": [item] })),
        edit("one\n"),
        Says::Words("Done."),
        Says::Words("It is right."),
    ];
    let mut rig = rig(script);
    rig.say("change it").await;
    assert_eq!(efforts(&rig), ["high", "medium", "medium", "high"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_three_repairs_that_do_not_help_the_first_one_goes_on() {
    let mut script = Vec::new();
    for text in ["one\n", "two\n", "three\n", "four\n"] {
        script.extend([edit(text), check("bad")]);
    }
    script.extend([edit("five\n"), check("good"), Says::Words("Done.")]);
    let mut rig = rig(script);
    rig.say("change it").await;
    let (high, medium) = (json!("high"), json!("medium"));
    let expected = [vec![high.clone()], vec![medium; 7], vec![high; 3]].concat();
    assert_eq!(efforts(&rig), expected, "and it ends the request itself");
}

#[tokio::test(flavor = "multi_thread")]
async fn who_writes_is_set_and_never_stronger_than_who_decides() {
    let at = |tier: &str, effort: &str| (tier.to_owned(), json!(effort));
    let first = || at("T2", "high");
    for (set, writer) in [
        (vec![("writer_effort", "low")], at("T2", "low")),
        (vec![("writer", "T3")], at("T3", "high")),
        (
            vec![("writer", "T3"), ("writer_effort", "max")],
            at("T3", "max"),
        ),
        (vec![("writer", "T1")], first()),
        (vec![("writer_effort", "high")], first()),
        (vec![("effort", "low")], at("T2", "low")),
    ] {
        let mut rig = rig(vec![
            edit("one\n"),
            Says::Words("Done."),
            Says::Words("Yes."),
        ]);
        let values: Vec<_> = set.iter().map(|(key, word)| (*key, json!(word))).collect();
        rig.set(&values);
        rig.say("change it").await;
        let second = (tiers(&rig)[1].clone(), efforts(&rig)[1].clone());
        assert_eq!(second, writer, "{set:?}");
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
