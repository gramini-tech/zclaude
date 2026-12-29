//! The opinions inside the loop: what one turn gets told, and when it may end.

use super::*;
use crate::session::ask::Ask;
use crate::session::event::Part;

/// The model that checks claims finds this one.
fn claims(claim: &str, missing: &str) -> Says {
    let claims = json!([{ "claim": claim, "missing": missing }]);
    Says::Call("record_claims", json!({ "claims": claims }))
}

fn told(rig: &Rig, wanted: &str) -> Vec<String> {
    let bodies = rig.bodies().into_iter();
    bodies
        .filter_map(|b| match b {
            Body::Told { key, text, .. } if key == wanted => Some(text),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_claims_more_than_the_commands_show_gets_one_note() {
    let mut rig = Rig::new(vec![
        write("a.txt", "one\n"),
        Says::Words("Written, and all tests pass."),
        Says::Words("Written. The tests were not run."),
    ]);
    let found = claims("all tests pass", "no test was run");
    rig.checks.lock().unwrap().extend([found.clone(), found]);
    rig.say("make a file").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let notes = told(&rig, "rule.14.2");
    assert_eq!(notes.len(), 1, "one round of it, not two: {notes:?}");
    assert!(notes[0].contains("\"all tests pass\" (no test was run)"));
    // Its account is kept: it is told so, and only adds to it.
    let account = told(&rig, "account");
    assert!(
        account.len() == 1 && account[0].contains("is kept"),
        "{account:?}"
    );
    assert!(
        rig.last_words()
            .contains("claims more than the commands show")
    );
    assert_eq!(rig.requests().len(), 3);
    // A turn that changed nothing asks nobody.
    let before = rig.seen.lock().unwrap().len();
    rig.say("thanks").await;
    assert_eq!(rig.seen.lock().unwrap().len(), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_that_still_fails_is_asked_after_and_never_put_on_the_list() {
    let script = || {
        let item = json!({"add": {"text": "a", "kind": "development", "check": "test -e a.txt"}});
        Rig::new(vec![
            Says::Call("list", item),
            write("a.txt", "one\n"),
            Says::Call("shell", json!({ "run": "cargo test --manifest-path none" })),
            Says::Words("Written."),
            Says::Words("The tests fail: there is no crate here."),
        ])
    };
    let left = json!([{ "claim": "cargo test --manifest-path none", "kind": "left_out" }]);
    // Whoever compares says that the message leaves it out, or that it does not.
    for (found, notes) in [(left, 1), (json!([]), 0)] {
        let mut rig = script();
        let says = Says::Call("record_claims", json!({ "claims": found }));
        rig.checks.lock().unwrap().push_back(says);
        rig.say("make a file").await;
        let told = told(&rig, "rule.14.2");
        assert_eq!(told.len(), notes, "{told:?}");
        assert!(
            told.iter()
                .all(|one| one.contains("your message does not say so"))
        );
        assert_eq!(rig.journal.list(|list| list.items().len()), 1);
        let seen = rig.seen.lock().unwrap();
        let mut asked = seen.iter().filter(|one| one.body.contains(CHECK));
        assert!(asked.any(|one| one.body.contains("Checks whose last run failed")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_commands_have_shown_is_not_asked_of_a_model() {
    let item = json!({"add": {"text": "a", "kind": "development", "check": "test -e a.txt"}});
    let mut rig = Rig::new(vec![
        Says::Call("list", item),
        write("a.txt", "one\n"),
        Says::Words("Written."),
        write("b.txt", "two\n"),
        Says::Words("Written too."),
    ]);
    let asked = |rig: &Rig| {
        let seen = rig.seen.lock().unwrap();
        seen.iter().filter(|one| one.body.contains(CHECK)).count()
    };
    rig.say("make a file").await;
    assert_eq!((rig.end(), asked(&rig)), (TurnEnd::Done, 0));
    rig.say("make another").await;
    assert_eq!((rig.end(), asked(&rig)), (TurnEnd::Done, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_of_the_harness_is_answered_by_a_server_that_streams_only_when_asked() {
    let (base, seen) = http_server(|request| {
        let body: Value = serde_json::from_str(&request.body).unwrap();
        if body.get("stream") == Some(&json!(true)) {
            stream(&Says::Words("yes"))
        } else {
            Answer::ok(
                &json!({ "type": "message", "content": [{ "type": "text", "text": "yes" }] }),
            )
        }
    });
    let asker = drive::Asker::new(
        model::Model::new(Models {
            base,
            ..Models::default()
        }),
        None,
    );
    let body = json!({ "model": "T4", "messages": [] });
    let reply = asker.once("claim check", &body, &Cancel::default()).await;
    let text = "yes".to_owned();
    assert_eq!(reply.unwrap().parts, [Part::Text { text }]);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_of_claims_that_does_not_answer_holds_nothing_up() {
    use crate::native::opinion::claims::check;
    let (base, _) = http_server(|_| {
        std::thread::sleep(Duration::from_millis(400));
        stream(&claims("all tests pass", ""))
    });
    let asker = drive::Asker::new(
        model::Model::new(Models {
            base,
            ..Models::default()
        }),
        None,
    );
    let within = async |ms| {
        let body = json!({ "model": "T4", "messages": [] });
        check(&asker, &body, Duration::from_millis(ms), &Cancel::default()).await
    };
    let from = std::time::Instant::now();
    assert_eq!(within(50).await, None);
    assert!(from.elapsed() < Duration::from_millis(350));
    assert!(within(20_000).await.is_some(), "one in time is read");
}

#[tokio::test(flavor = "multi_thread")]
async fn whether_it_is_production_is_asked_once_and_assumed() {
    let mut rig = Rig::new(vec![
        Says::Call("shell", json!({ "run": "cat a.txt" })),
        Says::Words("nothing there"),
        write("a.txt", "one\n"),
        write("b.txt", "two\n"),
    ]);
    std::fs::create_dir(rig.work.join(".git")).unwrap();
    let asked = |rig: &Rig| -> Vec<Ask> {
        let bodies = rig.bodies().into_iter();
        bodies
            .filter_map(|b| match b {
                Body::Asked(ask) => Some(ask),
                _ => None,
            })
            .collect()
    };
    rig.say("look").await;
    assert!(asked(&rig).is_empty(), "nothing was changed");
    rig.say("make two files").await;
    let asks = asked(&rig);
    assert_eq!(asks.len(), 1, "{asks:?}");
    let is_assumed =
        |b: &Body| matches!(b, Body::Answered { ask, assumed: true, .. } if *ask == asks[0].id);
    assert!(rig.bodies().iter().any(is_assumed));
    // The person says otherwise: that is kept, and the next session does not ask.
    let value = json!({ "production": "yes" });
    let ask = asks[0].id.clone();
    rig.order(What::Answer { ask, value }).unwrap();
    let kept = rig.home.root().join("projects");
    let settings = walk(&kept);
    assert_eq!(settings, ["production = true\n"], "{settings:?}");
}

/// What a rule holds goes to whoever works first: most find another way. The person is asked when
/// the same call is made again.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_asks_the_person_only_when_the_call_is_made_again() {
    let remove = || Says::Call("shell", json!({ "run": "rm util.js" }));
    let mut rig = Rig::new(vec![remove(), remove(), Says::Words("It is gone.")]);
    std::fs::write(rig.work.join("util.js"), "export const a = 1;\n").unwrap();
    let uses = "import { a } from './util.js';\n";
    std::fs::write(rig.work.join("app.js"), uses).unwrap();
    rig.set(&[("mode", json!("bypass"))]);
    let content = vec![Block::text("tidy up")];
    rig.order(What::Say { content }).unwrap();
    rig.until(|rig| !rig.journal.now().asks.is_empty()).await;
    let requests = rig.requests();
    assert_eq!(requests.len(), 2, "the first time it is only told");
    assert!(requests[1].contains("util.js would be deleted and is used in 1 place"));
    assert!(requests[1].contains("make the same call again and the user is asked"));
    assert!(rig.work.join("util.js").exists());
    let ask = rig.journal.now().asks[0].id.clone();
    let value = crate::session::ask::allow(0);
    rig.order(What::Answer { ask, value }).unwrap();
    rig.quiet(3).await;
    assert!(!rig.work.join("util.js").exists());
}

fn walk(folder: &std::path::Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else if path.ends_with("project.toml") {
            found.push(std::fs::read_to_string(path).unwrap());
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn the_house_answers_for_itself_and_hears_a_standing_word() {
    let mut rig = Rig::new(vec![Says::Words("fixed")]);
    rig.order(What::Say {
        content: vec![Block::text("/remember Always use tabs here.")],
    })
    .unwrap();
    let is_kept = |body: &Body| {
        matches!(body, Body::Shown { blocks, .. }
        if crate::session::block::say_all(blocks).contains("Remembered: added always-use-tabs-here"))
    };
    rig.until(|rig| rig.bodies().iter().any(is_kept)).await;
    assert!(rig.seen.lock().unwrap().is_empty(), "no model is asked");
    rig.say("Fix the form. Never touch the lock file.").await;
    assert_eq!(rig.requests().len(), 1);
    assert!(!rig.last_words().contains("Remembered"));
    let rules = rig.home.root().join("projects");
    let mut found = Vec::new();
    for entry in ignore::WalkBuilder::new(rules).build().flatten() {
        found.extend(entry.file_name().to_str().map(str::to_owned));
    }
    for name in ["always-use-tabs-here.md", "never-touch-the-lock-file.md"] {
        assert!(found.iter().any(|f| f == name), "{name}: {found:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_is_held_by_its_sign_also_in_a_window_that_goes_without_its_words() {
    use crate::native::boot::Places;
    use crate::native::boot::taught::Taught;
    use crate::native::opinion::signs;

    let mut rig = Rig::new(vec![
        Says::Call("shell", json!({ "run": "echo with npm install" })),
        Says::Call("shell", json!({ "run": "echo with make world > a.txt" })),
        Says::Words("done"),
    ]);
    let places = Places::of(&rig.work, &rig.home, &Env::default());
    let folder = places.own().join("rules");
    std::fs::create_dir_all(&folder).unwrap();
    crate::native::gate::trust::is_ours(&places);
    let rule = |name: &str, about: &str, more: &str| {
        let text = format!("---\ndescription: {about}\n{more}\n---\n");
        std::fs::write(folder.join(format!("{name}.md")), text).unwrap();
    };
    // Which windows go without a rule follows from its name: one that this window has, and one
    // that it has not.
    let is_left_out = |name: &str| {
        rule(name, "Try.", "sign: npm install\nfrom: failures");
        let found = signs::left_out(&Taught::read(&places.own()), "s", 0);
        std::fs::remove_file(folder.join(format!("{name}.md"))).unwrap();
        !found.is_empty()
    };
    let names: Vec<String> = (0..40).map(|n| format!("r{n}")).collect();
    let (out, within): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| is_left_out(n));
    rule(
        out[0],
        "Install with pnpm.",
        "sign: npm install\nfrom: failures",
    );
    rule(
        within[0],
        "Use the clock.",
        "sign: gettimeofday\nfrom: failures",
    );
    rule(
        "world",
        "Never build the world.",
        "sign: make world\nfrom: you\nrefuse: yes",
    );
    rig.restart_after(vec![]);
    rig.say("go").await;
    let request: Value = serde_json::from_str(&rig.requests()[0]).unwrap();
    let system = request["system"].to_string();
    assert!(system.contains("Use the clock.") && system.contains("Never build the world."));
    assert!(!system.contains("Install with pnpm."), "{system}");
    assert_eq!(
        told(&rig, &format!("untold..cdeck/rules/{}.md", out[0])),
        [""]
    );
    let words = rig.last_words();
    assert!(
        words.contains("was not followed: Install with pnpm."),
        "{words}"
    );
    assert!(
        words.contains("Never build the world. (.cdeck/rules/world.md)"),
        "{words}"
    );
    assert!(!rig.work.join("a.txt").exists());
}
