//! What a skill or a role asks for beside its text, and the folders that a session has besides its
//! own.

use super::task::start;
use super::*;
use crate::session::options::{Chosen, FOLDERS, TURNS};
use crate::session::reading::read;

fn page(head: &str, body: &str) -> Value {
    json!(format!("---\n{head}\n---\n{body}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_lends_its_tools_and_its_model_for_one_turn() {
    let fix = page(
        "description: Fix an issue.\nallowed-tools: Write\ndisallowed-tools: Bash(touch *)\nmodel: haiku",
        "Fix $0 now: !`echo at $((1+1))`",
    );
    let touch = |file: &str| Says::Call("shell", json!({ "run": format!("touch {file}") }));
    let mut rig = Rig::with(
        &[("claude/skills/fix/SKILL.md", &fix)],
        vec![
            write("a.txt", "one\n"),
            touch("b.txt"),
            Says::Words("Fixed."),
            touch("c.txt"),
        ],
    );
    rig.set(&[("mode", json!("ask"))]);
    rig.say("/fix 42").await;
    let first = &rig.requests()[0];
    assert!(first.contains("Fix 42 now: at 2"), "{first}");
    assert!(first.contains("\"model\":\"T4\""), "{first}");
    assert!(rig.work.join("a.txt").exists(), "it may write unasked");
    let results = rig.results();
    assert!(results[1].contains("Bash(touch *)"), "{results:?}");
    rig.say("and once more").await;
    assert!(rig.work.join("c.txt").exists(), "{:?}", rig.results());
    let last = rig.requests().pop().unwrap();
    assert!(last.contains("\"model\":\"T2\""), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_that_wants_a_child_for_it_gets_one() {
    let look = page(
        "description: Look for dead code. And more.\ncontext: fork\nagent: Explore\neffort: low",
        "Look through $ARGUMENTS.",
    );
    let mut rig = Rig::with(
        &[("claude/skills/look/SKILL.md", &look)],
        vec![Says::Words("I wait.")],
    );
    rig.tell("/look src");
    rig.waiting(1).await;
    assert!(rig.last_words().contains("its answer comes by itself"));
    let posted = rig.posted();
    let (opened, said) = (&posted[0].1, &posted[1].1);
    assert_eq!(opened["brief"]["paths"], json!([]), "it only looks");
    assert_eq!(opened["set"]["effort"], "low");
    let words = said["content"][0]["text"].as_str().unwrap();
    assert!(words.starts_with("Outcome: look: Look for dead code.\n"));
    assert!(words.contains("Look through src."), "{words}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_has_the_role_that_the_settings_name_and_only_its_tools() {
    let settings = json!({ "agent": "looker", "effortLevel": "medium" });
    let role = page(
        "name: looker\ndescription: Looks.\ntools: Read",
        "Look, and touch nothing.",
    );
    let files = [
        ("claude/settings.json", &settings),
        ("claude/agents/looker.md", &role),
    ];
    let mut rig = Rig::with(&files, vec![write("a.txt", "one\n")]);
    rig.set(&[("mode", json!("bypass"))]);
    rig.say("go").await;
    let first = &rig.requests()[0];
    assert!(first.contains("Look, and touch nothing."), "{first}");
    let no = "the role of this session has no Write, only Read";
    let results = rig.results();
    assert!(results[0].contains(no), "{results:?}");
    assert!(!rig.work.join("a.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_takes_from_its_role_what_its_lead_does_not_name() {
    let role = page(
        "name: tester\ndescription: Tests.\nmodel: claude-haiku-9\neffort: low\nmaxTurns: 7\nmemory: user\nskills: [style]\npermissionMode: plan",
        "Test it well.",
    );
    let style = page("description: How to write.", "Write short lines.");
    let known = json!("The fixtures are slow.");
    let files = [
        ("claude/agents/tester.md", &role),
        ("claude/skills/style/SKILL.md", &style),
        ("claude/agent-memory/tester/MEMORY.md", &known),
    ];
    let named = start(&["src"], &json!({ "role": "tester", "tier": null }));
    let mut rig = Rig::with(&files, vec![named, Says::Words("I wait.")]);
    rig.tell("go");
    rig.waiting(2).await;
    let posted = rig.posted();
    let (opened, said) = (&posted[0].1, &posted[1].1);
    assert_eq!(opened["tier"], "T4");
    let set = json!({ "effort": "low", "mode": "plan", "turns": 7 });
    assert_eq!(opened["set"], set);
    let notes = opened["brief"]["notes"].as_str().unwrap();
    assert!(notes.ends_with("claude/agent-memory/tester"), "{notes}");
    let words = said["content"][0]["text"].as_str().unwrap();
    for holds in ["Test it well.", "Write short lines.", "fixtures are slow"] {
        assert!(words.contains(holds), "{holds}: {words}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_ends_its_turn_after_the_replies_that_it_was_given() {
    let look = || Says::Call("shell", json!({ "run": "echo x" }));
    let mut rig = Rig::new(vec![look(), look(), look()]);
    rig.set(&[(TURNS, json!(2))]);
    rig.say("go").await;
    assert_eq!(rig.requests().len(), 2);
    assert!(!rig.requests()[0].contains("the last reply that you have"));
    assert!(rig.last_words().contains("the last reply that you have"));
    let TurnEnd::Failed(fault) = rig.end() else {
        panic!("{:?}", rig.end())
    };
    assert!(fault.what.contains("after 2 replies"), "{fault}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_added_is_worked_in_and_its_skills_are_used() {
    let ship = page("description: Ship it.", "Ship from $0.");
    let files = [("other/.claude/skills/ship/SKILL.md", &ship)];
    let mut rig = Rig::with(&files, vec![]);
    let no = rig.call("/add-dir ../nowhere").await;
    assert!(no.contains("There is no folder"), "{no}");
    let said = rig.call("/add-dir ../other").await;
    assert!(said.contains("can be read and written"), "{said}");
    let other = crate::model::spelling::real(rig.dir.path().join("other")).unwrap();
    let folders = |rig: &Rig| read::<Chosen>(&rig.journal.events().unwrap()).folders;
    assert_eq!(folders(&rig), [&*other]);
    rig.say("go").await;
    let first = &rig.requests()[0];
    assert!(first.contains(&*other.to_string_lossy()), "{first}");
    // Another worker has it from the log.
    rig.restart_after(vec![]);
    rig.say("/ship here").await;
    let words = rig.last_words();
    assert!(words.contains("Ship from here."), "{words}");
    assert!(rig.call("/add-dir").await.contains("other"));
    rig.set(&[(FOLDERS, json!("not/whole\n"))]);
    assert_eq!(folders(&rig).len(), 0);
}
