//! A question put to `look`: a small model beside the session searches, code quotes the lines, and the
//! session's own conversation holds nothing of the search.

use super::*;

fn look(ops: &Value) -> Says {
    Says::Call("look", json!({ "ops": ops }))
}

/// The requests of the small model.
fn beside(rig: &Rig) -> Vec<Seen> {
    let seen = rig.seen.lock().unwrap();
    let is_beside = |one: &&Seen| one.header("x-cdeck-why") == Some("question");
    seen.iter().filter(is_beside).cloned().collect()
}

fn told(rig: &Rig, wanted: &str) -> usize {
    let is_it = |body: &Body| matches!(body, Body::Told { key, .. } if key == wanted);
    rig.bodies().iter().filter(|body| is_it(body)).count()
}

fn with_files(script: Vec<Says>) -> Rig {
    let rig = Rig::new(script);
    let mut colours = String::new();
    for n in 1..=60 {
        let _ = writeln!(colours, "colour {n}");
    }
    std::fs::create_dir_all(rig.work.join("src")).unwrap();
    std::fs::write(rig.work.join("src/colours.txt"), colours).unwrap();
    std::fs::write(rig.work.join("notes.txt"), "a note\n").unwrap();
    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_answered_with_the_lines_and_without_the_search() {
    let places = r#"```json
{"places":[{"path":"src/colours.txt","from":030,"to":31,"what":"the shades"},{"path":"src/gone.txt","from":1,"to":2,"what":"made up"}],"missing":["the tints"]}
```"#;
    let mut rig = with_files(vec![
        look(&json!([
            { "ask": "I am about to add a shade. Where are they?", "in": "src" },
            { "read": "notes.txt" },
        ])),
        look(&json!([{ "find": "colour 3", "in": "src" }])),
        Says::Words(places),
        Says::Words("I have seen them."),
    ]);
    rig.say("add a shade").await;
    let results = rig.results();
    let [result] = results.as_slice() else {
        panic!("{results:?}");
    };
    // What was read comes first, in its place, and then what the question found.
    let at = |words: &str| {
        result
            .find(words)
            .unwrap_or_else(|| panic!("{words}: {result}"))
    };
    assert!(at("a note") < at("- src/colours.txt:30-31 the shades"));
    assert!(at("It did not find: the tints") < at("colour 15"));
    assert!(result.contains("colour 46") && !result.contains("colour 47"));
    assert!(!result.contains("gone.txt") && !result.contains("colour 14\\n"));

    let beside = beside(&rig);
    assert_eq!(beside.len(), 2);
    let first: Value = serde_json::from_str(&beside[0].body).unwrap();
    assert_eq!(first["model"], "T4");
    let fields = &first["tools"][0]["input_schema"]["properties"]["ops"]["items"]["properties"];
    assert!(fields["find"].is_object() && fields["ask"].is_null());
    let asked = first["messages"][0]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        asked,
        "I am about to add a shade. Where are they?\n\nLook in src."
    );
    assert!(beside[1].body.contains("colour 39"), "it saw what it found");

    let requests = rig.requests();
    assert_eq!(requests.len(), 4);
    assert!(!requests[3].contains("colour 3\\\"") && !requests[3].contains("made up"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_without_an_answer_says_so_and_leaves_the_reading() {
    let mut rig = with_files(vec![
        look(&json!([{ "ask": "Where are the shades?" }, { "read": "notes.txt" }])),
        Says::Words("They are somewhere in src."),
        Says::Words("As I said."),
        Says::Words("I look myself."),
    ]);
    rig.say("add a shade").await;
    let results = rig.results();
    assert!(results[0].contains("a note"), "{results:?}");
    assert!(
        results[0].contains(
            "The question got no answer: what came back named no places. Search for it yourself"
        ),
        "{results:?}"
    );
    let beside = beside(&rig);
    assert!(beside[1].body.contains("That was not the JSON"));
    // The small model cannot ask in its turn, and has no other tool.
    let mut rig = with_files(vec![
        look(&json!([{ "ask": "Where are the shades?" }])),
        Says::Calls(vec![
            ("look", json!({ "ops": [{ "ask": "you tell me" }] })),
            ("shell", json!({ "run": "touch made" })),
        ]),
        Says::Words(r#"{"places":[]}"#),
        Says::Words("There are none."),
    ]);
    rig.say("add a shade").await;
    assert!(rig.results()[0].contains("found no place"));
    assert!(!rig.work.join("made").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_only_searches_is_told_once_of_the_question() {
    let find = |words: &str| look(&json!([{ "find": words }]));
    let shell = |run: &str| Says::Call("shell", json!({ "run": run }));
    let read = || look(&json!([{ "read": "notes.txt" }]));
    let ask = || look(&json!([{ "ask": "Where?" }]));
    for (script, tier, times) in [
        (vec![read(), find("a"), find("b")], "T3", 1),
        (vec![shell("grep -rn colour . | head"), find("b")], "T3", 1),
        (
            vec![shell("cd src && ls | xargs wc -l; awk '/3/' *.txt")],
            "T3",
            1,
        ),
        // What is named is only read; what changes something is work; and a small model is as cheap.
        (vec![read(), write("b.txt", "b\n")], "T3", 0),
        (vec![shell("cat notes.txt; cargo check")], "T3", 0),
        (vec![ask()], "T3", 0),
        // A strong one finds its way.
        (vec![find("a"), find("b")], "T2", 0),
        (vec![find("a"), find("b")], "T4", 0),
    ] {
        let mut rig = with_files(script);
        rig.set(&[("tier", json!(tier))]);
        rig.say("where is it?").await;
        assert_eq!(told(&rig, "question"), times, "{:#?}", rig.bodies());
    }
}
