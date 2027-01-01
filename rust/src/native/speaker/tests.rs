use serde_json::json;

use super::*;
use crate::native::tools::testkit;
use crate::session::event::Body;
use crate::session::word::Answers;

#[tokio::test]
async fn a_word_to_the_owner_stays_in_the_session_and_reads_what_it_names() {
    let (_dir, cx) = testkit::cx();
    std::fs::write(cx.cwd.join("plan.md"), "# Faster start\n").unwrap();
    let input = json!({ "to": "owner", "text": "Ready.", "paper": "plan.md", "answers": true });
    let acts = acts(TELL, &input, &cx.cwd);
    assert_eq!((acts.len(), &acts[0]), (2, &Act::read("plan.md", &cx.cwd)));
    Speaker::from(&cx).says(TELL, &input).await.unwrap();
    let events = cx.journal.events().unwrap();
    let Body::Rang(word) = &events.last().unwrap().body else {
        panic!("nothing was said");
    };
    assert!(word.answers == Answers::Read && word.paper.is_some());
    let both = json!({ "to": ["owner", "den/t1"], "text": "Hello" });
    let why = Speaker::from(&cx).says(TELL, &both).await.unwrap_err();
    assert!(why.contains("by themselves"), "{why}");
    assert_eq!(super::acts("who", &json!({}), &cx.cwd)[0].tool, "Fleet");
}

#[tokio::test]
async fn files_and_leave_for_a_session_are_judged_as_its_own_and_leave_never_without_a_gate() {
    let (_dir, cx) = testkit::cx();
    let words = "Run outside the fence: ./count --all";
    let input =
        json!({ "to": ["den/t1"], "text": "", "question": "q", "allow": words, "files": ["a"] });
    let acts = acts(TELL, &input, &cx.cwd);
    assert_eq!(acts[0], Act::read("a", &cx.cwd));
    let leave = Act {
        is_unasked: true,
        ..Act::run("./count --all", Some(ELSEWHERE.to_owned()))
    };
    assert_eq!((acts.len(), &acts[1]), (3, &leave));
    let unjudged = Speaker {
        is_judged: false,
        ..Speaker::from(&cx)
    };
    let why = unjudged.says(TELL, &input).await.unwrap_err();
    assert_eq!(why, NOT_YOURS);
    // With one it goes on, as far as the file that is not there.
    let why = Speaker::from(&cx).says(TELL, &input).await.unwrap_err();
    assert!(why.starts_with("a is not read"), "{why}");
}

#[tokio::test]
async fn no_login_and_no_key_goes_along_with_a_word() {
    let (_dir, cx) = testkit::cx();
    let keys = cx.journal.home().keys();
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("private"), "secret").unwrap();
    std::fs::write(cx.cwd.join(".credentials.json"), "secret").unwrap();
    let key = keys.join("private");
    for path in [key.to_str().unwrap(), ".credentials.json"] {
        for to in ["owner", "den/t1"] {
            let input = json!({ "to": [to], "text": "Look.", "files": [path] });
            let why = Speaker::from(&cx).says(TELL, &input).await.unwrap_err();
            assert!(why.contains("a login or a key"), "{to} {path}: {why}");
        }
    }
}

#[test]
fn it_offers_the_calls_of_a_main_agent() {
    let tools: Vec<String> = card().tools.into_iter().map(|tool| tool.name).collect();
    assert_eq!(tools, ["who", "tell", "note", "recall", "start"]);
    assert!(offers("start") && !offers("stop"));
}
