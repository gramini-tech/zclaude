//! Whole runs, with a model that answers from a list and no network.

use std::sync::Mutex;

use super::learn::tests::{failing, owner, proof, source};
use super::*;
use crate::native::boot::testkit::{Scratch, scratch};

#[derive(Default)]
struct Fake {
    answers: Mutex<Vec<String>>,
    seen: Mutex<Vec<String>>,
    /// Never answers, as a run that is killed while it waits.
    silent: bool,
}

impl Mind for Fake {
    async fn answer(&self, body: &str) -> Result<Answer, String> {
        self.seen.lock().unwrap().push(body.to_owned());
        if self.silent {
            std::future::pending::<()>().await;
        }
        let mut answers = self.answers.lock().unwrap();
        if answers.is_empty() {
            return Err("no answer".to_owned());
        }
        Ok(Answer {
            text: answers.remove(0),
            used: None,
            request: None,
        })
    }
}

fn rig(answers: &[&str]) -> Rig<Fake> {
    Rig {
        mind: Fake {
            answers: Mutex::new(answers.iter().map(|a| (*a).to_owned()).collect()),
            ..Fake::default()
        },
        now_ms: 1_800_000_000_000,
        budget: 1_000_000,
        trusted: true,
        machine: "lab-box".to_owned(),
        homes: vec![],
        names: vec!["Ada Example".to_owned()],
        projects: vec![],
        path: vec![],
    }
}

fn project() -> (Scratch, House, tempfile::TempDir) {
    let at = scratch("");
    std::fs::create_dir_all(at.places.root.join(".cdeck")).unwrap();
    let home = tempfile::tempdir().unwrap();
    let house = House::new(at.places.clone(), Home::at(home.path()));
    (at, house, home)
}

fn read(at: &Scratch, path: &str) -> String {
    std::fs::read_to_string(at.places.root.join(path)).unwrap_or_default()
}

const LEARNED: &str = r#"{"proposals":[{"name":"check-needs-source","description":"A failing check is cured in the source.","when":"edit src/**","body":"When `make check` fails, fix `src/a.rs`.","evidence":["f1#2"]}]}"#;

fn teaching() -> Vec<Source> {
    vec![
        source("s", &[owner("Always run `make emu` first."), proof()]),
        source("f1", &failing()),
        source("f2", &failing()),
    ]
}

#[tokio::test]
async fn a_run_writes_each_rule_once_and_logs_why() {
    let (at, house, _home) = project();
    let rig = rig(&[LEARNED]);
    let run = house.run(&rig, &teaching()).await.unwrap();
    assert_eq!((run.changes.len(), run.asked), (2, 1), "{run:?}");
    let standing = read(&at, ".cdeck/rules/always-run-make-emu-first.md");
    assert!(standing.contains("from: you"), "{standing}");
    let failure = read(&at, ".cdeck/rules/check-needs-source.md");
    assert!(failure.contains("from: failures") && failure.contains("`make check`"));
    let sent = rig.mind.seen.lock().unwrap()[0].clone();
    assert!(sent.contains(r#""model":"T4""#), "{sent}");
    assert!(!sent.contains("boom"), "a command's output is never sent");
    let again = house.run(&rig, &teaching()).await.unwrap();
    assert_eq!((again.changes.len(), again.asked), (0, 0), "{again:?}");
    assert_eq!(house.changes().unwrap().len(), 2);
    assert!(house.last_run_ms().unwrap() > 0);
    let glance = crate::session::reading::Glance::of(&house.log_events().unwrap());
    assert_eq!(glance.unanswered().len(), 0, "a worker would be started");
}

#[tokio::test]
async fn budget_zero_asks_nothing_and_leaves_the_lesson_for_a_run_that_can() {
    let (at, house, _home) = project();
    let mut poor = rig(&[LEARNED]);
    poor.budget = 0;
    let run = house.run(&poor, &teaching()).await.unwrap();
    assert_eq!(run.asked, 0);
    assert!(poor.mind.seen.lock().unwrap().is_empty());
    assert_eq!(run.changes.len(), 1, "the person's words cost nothing");
    poor.budget = 9_000;
    assert_eq!(
        house.run(&poor, &teaching()).await.unwrap().asked,
        0,
        "the worst case does not fit"
    );
    assert_eq!(
        house.last_run_ms().unwrap(),
        0,
        "what is used goes on being counted until the lesson is paid for"
    );
    let run = house.run(&rig(&[LEARNED]), &teaching()).await.unwrap();
    assert_eq!(run.asked, 1);
    assert_ne!(read(&at, ".cdeck/rules/check-needs-source.md"), "");
}

#[tokio::test]
async fn a_run_killed_while_it_waits_leaves_whole_files_and_the_next_goes_on() {
    let (at, house, _home) = project();
    let mut hung = rig(&[]);
    hung.mind.silent = true;
    let teaching = teaching();
    let killed = tokio::time::timeout(Duration::from_millis(200), house.run(&hung, &teaching));
    assert!(killed.await.is_err());
    let before = read(&at, ".cdeck/rules/always-run-make-emu-first.md");
    assert!(before.ends_with("first\n"), "{before}");
    let run = house.run(&rig(&[LEARNED]), &teaching).await.unwrap();
    assert_eq!(
        run.changes.len(),
        1,
        "what was written is not written twice: {run:?}"
    );
    assert_eq!(
        read(&at, ".cdeck/rules/always-run-make-emu-first.md"),
        before
    );
}

#[tokio::test]
async fn what_is_undone_is_not_learned_again() {
    let (at, house, _home) = project();
    let path = ".cdeck/rules/always-run-make-emu-first.md";
    house.run(&rig(&[LEARNED]), &teaching()).await.unwrap();
    let change = house.changes().unwrap().remove(0);
    assert!(house.undo(&change.id).unwrap().undone);
    assert_eq!(read(&at, path), "");
    assert!(house.undo(&change.id).is_err());
    assert!(house.undo("9-9").is_err());
    assert!(house.changes().unwrap()[0].undone);
    let mut more = teaching();
    more.push(source(
        "s2",
        &[owner("Always run `make emu` first."), proof()],
    ));
    house.run(&rig(&[]), &more).await.unwrap();
    assert_eq!(read(&at, path), "");
}

#[tokio::test]
async fn where_a_rule_and_your_file_clash_yours_stands_untouched() {
    let (at, house, _home) = project();
    at.work("CLAUDE.md", "Never start the emulator.\n");
    let clashing = LEARNED.replace("\"evidence\"", "\"clashes\":\"CLAUDE.md\",\"evidence\"");
    let rig = rig(&[&clashing]);
    house.run(&rig, &teaching()).await.unwrap();
    assert_eq!(read(&at, "CLAUDE.md"), "Never start the emulator.\n");
    assert_eq!(read(&at, ".cdeck/rules/check-needs-source.md"), "");
    assert!(!rig.mind.seen.lock().unwrap()[0].contains("Never start the emulator"));
}

#[tokio::test]
async fn a_clash_between_rules_is_settled_in_one_write() {
    let (at, house, _home) = project();
    at.work(
        ".cdeck/rules/old.md",
        "---\nname: old\ndescription: Old way.\nfrom: failures\nsince: 2020-01-01\n---\nSkip the check.\n",
    );
    let clashing = LEARNED.replace("\"evidence\"", "\"clashes\":\"old\",\"evidence\"");
    let rig = rig(&[&clashing, r#"{"clash":true,"stands":1}"#]);
    house.run(&rig, &teaching()).await.unwrap();
    assert!(
        read(&at, ".cdeck/rules/old.md").is_empty(),
        "both never stand side by side"
    );
    assert_ne!(read(&at, ".cdeck/rules/check-needs-source.md"), "");
    assert!(rig.mind.seen.lock().unwrap()[1].contains(r#""model":"T3""#));
}

#[tokio::test]
async fn a_copy_of_the_houses_goes_and_one_of_yours_is_only_listed() {
    let (at, house, _home) = project();
    for (name, from) in [
        ("a", "failures"),
        ("b", "failures"),
        ("c", "you"),
        ("d", "you"),
    ] {
        let what = if from == "you" {
            "Deploys wait for green builds"
        } else {
            "Start the emulator before store checks"
        };
        let text = format!("---\nname: {name}\ndescription: {what}.\nfrom: {from}\n---\n{what}.\n");
        at.work(&format!(".cdeck/rules/{name}.md"), &text);
    }
    house.run(&rig(&[]), &[]).await.unwrap();
    let left: Vec<bool> = ["a", "b", "c", "d"]
        .iter()
        .map(|n| !read(&at, &format!(".cdeck/rules/{n}.md")).is_empty())
        .collect();
    assert_eq!(left, [true, false, true, true]);
}

#[tokio::test]
async fn notes_nobody_agreed_to_are_left_alone() {
    let (at, house, _home) = project();
    at.work(".cdeck/rules/x.md", "Somebody else's text.");
    let mut stranger = rig(&[LEARNED]);
    stranger.trusted = false;
    let run = house.run(&stranger, &teaching()).await.unwrap();
    assert!(run.changes.is_empty() && stranger.mind.seen.lock().unwrap().is_empty());
}

#[test]
fn two_notes_at_once_are_both_kept_and_a_private_one_leaves_the_project() {
    let (at, house, _home) = project();
    let rig = rig(&[]);
    std::thread::scope(|all| {
        for text in ["Webhooks retry 3 times.", "Exports run nightly."] {
            let (house, rig) = (&house, &rig);
            all.spawn(move || house.remember(text, rig).unwrap());
        }
    });
    assert_ne!(read(&at, ".cdeck/memory/webhooks-retry-3-times.md"), "");
    assert_ne!(read(&at, ".cdeck/memory/exports-run-nightly.md"), "");
    assert_eq!(house.changes().unwrap().len(), 2);
    let change = house.remember("Ask Ada first.", &rig).unwrap();
    assert!(
        change.what.contains("a name of the owner"),
        "{}",
        change.what
    );
    assert_eq!(read(&at, ".cdeck/memory/ask-ada-first.md"), "");
    assert!(at.places.memory().join("ask-ada-first.md").is_file());
    assert!(house.remember("  ", &rig).is_err());
    let none = said::hear(&house, "Fix the form, please.", &rig).unwrap();
    assert_eq!(none.len(), 0);
}

#[tokio::test]
async fn a_rule_follows_a_file_that_moved_and_a_dead_index_line_goes() {
    let (at, house, _home) = project();
    at.work("src/new/store.rs", "");
    at.work(
        ".cdeck/rules/store.md",
        "---\nname: store\ndescription: The store is `src/old/store.rs`.\nfrom: you\n---\nRead `src/old/store.rs` first.\n",
    );
    let memory = at.places.memory();
    std::fs::create_dir_all(&memory).unwrap();
    std::fs::write(memory.join("MEMORY.md"), "- [kept](k.md)\n- [gone](g.md)\n").unwrap();
    std::fs::write(memory.join("k.md"), "k").unwrap();
    let run = house.run(&rig(&[]), &[]).await.unwrap();
    assert_eq!(run.changes.len(), 2, "{run:?}");
    let rule = read(&at, ".cdeck/rules/store.md");
    assert!(rule.contains("Read `src/new/store.rs` first.") && rule.contains("from: you"));
    let index = std::fs::read_to_string(memory.join("MEMORY.md")).unwrap();
    assert_eq!(index, "- [kept](k.md)\n");
}

#[tokio::test]
async fn a_rule_of_yours_is_never_rewritten_and_you_are_asked_instead() {
    let (at, house, _home) = project();
    let yours = "---\nname: mine\ndescription: How a failing check is cured.\nfrom: you\n---\nRun it twice.\n";
    at.work(".cdeck/rules/mine.md", yours);
    let rewrite = LEARNED.replace("\"evidence\"", "\"change\":\"mine\",\"evidence\"");
    house.run(&rig(&[&rewrite]), &teaching()).await.unwrap();
    assert_eq!(read(&at, ".cdeck/rules/mine.md"), yours);
    let asked = house.questions(0).unwrap();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("`mine` looks out of date"), "{asked:?}");
}

#[tokio::test]
async fn a_learned_rule_that_names_somebody_never_reaches_the_repository() {
    let (at, house, _home) = project();
    let naming = LEARNED.replace("fix `src/a.rs`", "ask Ada, then fix `src/a.rs`");
    house.run(&rig(&[&naming]), &teaching()).await.unwrap();
    assert_eq!(read(&at, ".cdeck/rules/check-needs-source.md"), "");
    let kept = at.places.memory().join("check-needs-source.md");
    assert!(kept.is_file());
}

#[tokio::test]
async fn rules_always_in_force_have_a_ceiling_and_one_that_says_when_does_not_count() {
    let (at, house, _home) = project();
    let long = "Keep it short. ".repeat(write::ALWAYS / 15);
    let full = format!("---\nname: full\ndescription: Long.\nfrom: you\n---\n{long}\n");
    at.work(".cdeck/rules/full.md", &full);
    house.run(&rig(&[LEARNED]), &teaching()).await.unwrap();
    assert_eq!(
        read(&at, ".cdeck/rules/always-run-make-emu-first.md"),
        "",
        "it would always be in force"
    );
    assert_ne!(read(&at, ".cdeck/rules/check-needs-source.md"), "");
    assert!(house.questions(0).unwrap()[0].starts_with("No room for"));
}

#[test]
fn a_file_name_does_not_end_the_sentence_that_stands() {
    let said =
        "Fix it with `a.py`. Always run python3 check.py after a change. Thanks!\nnever push; ok?";
    assert_eq!(
        said::standing_in(said),
        [
            "Always run python3 check.py after a change",
            "never push; ok"
        ]
    );
    assert_eq!(
        said::standing_in("Do it now. It always failed."),
        Vec::<String>::new()
    );
}

#[test]
fn a_fact_that_the_person_says_to_remember_is_kept_at_once_and_a_step_of_the_work_is_not() {
    for (said, kept) in [
        (
            "For later sessions here remember: the lamp is on port 4711. Say ok.",
            "the lamp is on port 4711",
        ),
        (
            "Remember that exports run at 02:00.",
            "exports run at 02:00",
        ),
        (
            "Fix it, and remember that exports run at 02:00",
            "exports run at 02:00",
        ),
        ("please remember the lamp is blue", "the lamp is blue"),
    ] {
        assert_eq!(said::facts_in(said), [kept], "{said}");
    }
    for said in [
        "Remember to run the tests.",
        "Do you remember that exports run at 02:00?",
        "I remember that it was blue.",
        "I don't remember: was it blue",
        "It has to remember that the list is empty.",
        "Remember when it broke.",
        "The cache should remember the last page.",
        "Remember:",
    ] {
        assert_eq!(said::facts_in(said), Vec::<String>::new(), "{said}");
    }
    let (at, house, _home) = project();
    let said = "Never push. Remember that exports run nightly. Remember that you never sort.";
    let kept = said::hear(&house, said, &rig(&[])).unwrap();
    assert_eq!(kept.len(), 3, "{kept:?}");
    assert_ne!(read(&at, ".cdeck/memory/exports-run-nightly.md"), "");
    assert_ne!(read(&at, ".cdeck/rules/never-push.md"), "");
}

#[tokio::test]
async fn a_long_standing_word_is_said_in_other_words_before_it_is_committed() {
    let (at, house, _home) = project();
    let said = "Always run python3 check.py after you change a file.";
    let sources = [source("s", &[owner(said), proof()])];
    let heard = said::hear(&house, said, &rig(&[])).unwrap().remove(0);
    assert!(heard.what.starts_with("kept privately"), "{}", heard.what);
    let private = at.places.memory().join("always-run-python3-check-py.md");
    assert!(private.is_file());
    let answer = |body: &str| {
        json!({"proposals": [{"name": "check-each-change", "description": "Each change is checked.",
               "body": body, "evidence": ["s#1"]}]})
        .to_string()
    };
    let rule = ".cdeck/rules/check-each-change.md";
    // Left out what matters; a parrot; and then as it should be.
    let vague = rig(&[&answer("Check each change.")]);
    house.run(&vague, &sources).await.unwrap();
    assert_eq!(read(&at, rule), "");
    assert!(vague.mind.seen.lock().unwrap()[0].contains("quoted"));
    assert!(private.is_file());
    let more = [source("s", &[owner(said), proof(), owner(said), proof()])];
    let parrot = answer(said).replace("s#1", "s#3");
    house.run(&rig(&[&parrot]), &more).await.unwrap();
    assert_eq!((read(&at, rule).as_str(), private.is_file()), ("", true));
    let more = [source(
        "s",
        &[
            owner(said),
            proof(),
            owner(said),
            proof(),
            owner(said),
            proof(),
        ],
    )];
    let good = answer("After an edit, run `python3 check.py`.").replace("s#1", "s#5");
    let run = house.run(&rig(&[&good]), &more).await.unwrap();
    assert!(read(&at, rule).contains("from: you"), "{run:?}");
    assert!(!private.exists(), "one home for each fact");
    let index = std::fs::read_to_string(at.places.memory().join("MEMORY.md")).unwrap();
    assert_eq!(index, "");
    house.undo(&run.changes[0].id).unwrap();
    assert_eq!((read(&at, rule).as_str(), private.is_file()), ("", true));
}

fn told_it(name: &str) -> Body {
    fact("taught", json!([format!(".cdeck/rules/{name}.md")]))
}

fn fact(key: &str, value: Value) -> Body {
    Body::Told {
        key: key.to_owned(),
        value,
        text: String::new(),
        quoted: None,
    }
}

fn window() -> Body {
    Body::Window {
        system: "x".into(),
        tools: "x".into(),
        carried: None,
        upto: 0,
    }
}

#[tokio::test]
async fn a_rule_that_was_told_and_broken_gets_a_sign_unless_the_project_holds_it() {
    let (at, house, _home) = project();
    let yours =
        "---\nname: mine\ndescription: How a check is cured.\nfrom: you\n---\nIn the source.\n";
    at.work(".cdeck/rules/mine.md", yours);
    at.work("src/old.sh", "make check-fast\n");
    at.work("why.md", "Never say make check --force.\n");
    let answer = |sign: &str| {
        let more = format!("\"change\":\"mine\",\"sign\":\"{sign}\",\"evidence\"");
        LEARNED.replace("\"evidence\"", &more)
    };
    let mut told = teaching();
    told.push(source("t", &[told_it("mine")]));
    // It was in no session's text; the project has it; it is too short.
    house
        .run(&rig(&[&answer("make check --force")]), &teaching())
        .await
        .unwrap();
    // Each time with a cursor of its own, as if these sessions were new.
    let again = |n: usize| -> Vec<Source> {
        let mut again = told.clone();
        for source in &mut again {
            source.id.0 = format!("{n}{}", source.id.0);
        }
        again
    };
    for (n, sign) in ["make check-fast", "-f"].into_iter().enumerate() {
        let answer = answer(sign).replace("f1#", &format!("{n}f1#"));
        house.run(&rig(&[&answer]), &again(n)).await.unwrap();
    }
    assert_eq!(read(&at, ".cdeck/rules/mine.md"), yours);
    let answer = answer("make check --force").replace("f1#", "9f1#");
    house.run(&rig(&[&answer]), &again(9)).await.unwrap();
    let rule = read(&at, ".cdeck/rules/mine.md");
    assert!(rule.contains("\nsign: make check --force\n"), "{rule}");
    assert!(
        rule.contains("In the source.") && rule.contains("from: you"),
        "{rule}"
    );
}

#[tokio::test]
async fn ten_windows_without_a_rule_and_no_breach_leave_its_sign_alone() {
    let (at, house, _home) = project();
    let rule = |name: &str, from: &str| {
        let text = format!(
            "---\nname: {name}\ndescription: About {name}.\nsign: {name} --all\nfrom: {from}\nsince: 2020-01-01\n---\nThe {name} way.\n"
        );
        at.work(&format!(".cdeck/rules/{name}.md"), &text);
    };
    rule("alpha", "failures");
    rule("bravo", "failures");
    rule("delta", "you");
    let without = |name: &str| fact(&format!("untold..cdeck/rules/{name}.md"), json!(true));
    let mut bodies = Vec::new();
    for _ in 0..10 {
        bodies.extend([
            window(),
            without("alpha"),
            without("bravo"),
            without("delta"),
        ]);
    }
    let nine: Vec<Body> = bodies.iter().take(9 * 4).cloned().collect();
    house.run(&rig(&[]), &[source("w", &nine)]).await.unwrap();
    assert!(!read(&at, ".cdeck/rules/alpha.md").contains("silent"));
    // Ten windows went well for this one, and in one more it was broken.
    bodies.extend([window(), without("bravo")]);
    bodies.push(fact(
        "rule..cdeck/rules/bravo.md",
        json!({ "wants": "leave" }),
    ));
    house.run(&rig(&[]), &[source("w", &bodies)]).await.unwrap();
    let is_silent = |name: &str| {
        let text = read(&at, &format!(".cdeck/rules/{name}.md"));
        assert!(text.contains(&format!("sign: {name} --all")), "{text}");
        text.contains("\nsilent: yes\n")
    };
    assert_eq!(
        ["alpha", "bravo", "delta"].map(is_silent),
        [true, false, false]
    );
}

#[tokio::test]
async fn a_rule_of_yours_that_goes_on_being_broken_can_be_made_a_gate() {
    let (at, house, _home) = project();
    let text = "---\nname: mine\ndescription: Install with pnpm.\nsign: npm install\nfrom: you\n---\nAlways.\n";
    at.work(".cdeck/rules/mine.md", text);
    let broken = fact("rule..cdeck/rules/mine.md", json!({ "wants": "leave" }));
    let sources = ["a", "b"].map(|id| source(id, std::slice::from_ref(&broken)));
    house.run(&rig(&[]), &sources).await.unwrap();
    let more = [&sources[..], &[source("c", std::slice::from_ref(&broken))]].concat();
    house.run(&rig(&[]), &more).await.unwrap();
    let asked = house.questions(0).unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("refuse: yes"), "{asked:?}");
    assert_eq!(read(&at, ".cdeck/rules/mine.md"), text);
}

#[tokio::test]
async fn a_full_memory_folder_is_sorted_after_one_yes_and_the_files_stay() {
    let (at, house, _home) = project();
    let memory = at.places.memory();
    std::fs::create_dir_all(&memory).unwrap();
    let put = |name: &str, text: &str| std::fs::write(memory.join(name), text).unwrap();
    for n in 0..=sort::MANY {
        put(
            &format!("n{n}.md"),
            &format!("---\ndescription: Note {n}.\n---\nText {n}."),
        );
    }
    put(
        "n1.md",
        "---\ndescription: Note 1.\n---\nSee `src/gone.rs`.",
    );
    put(
        "MEMORY.md",
        "- [Note 1](n1.md) first\n- [Note 2](n2.md) second\n",
    );
    // Nobody has said yes: it is offered once, and no model is asked.
    let quiet = rig(&[]);
    house.run(&quiet, &[]).await.unwrap();
    put(
        "n5.md",
        &format!("---\ndescription: Note 5.\n---\n{}", "More. ".repeat(50)),
    );
    house.run(&quiet, &[]).await.unwrap();
    let asked = house.questions(0).unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("51 notes") && asked[0].contains("house sort"));
    assert_eq!(quiet.mind.seen.lock().unwrap().len(), 0);
    // A yes pays for it, whatever the run itself may spend, and a run without an answer leaves it
    // for the next one.
    let answer = r#"{"retire":[{"name":"n1","why":"stale"},{"name":"n2","why":"doubled","by":"n3"},{"name":"n4","why":"stale"}]}"#;
    let mut poor = rig(&[]);
    poor.budget = 0;
    poor.now_ms = u64::try_from(crate::model::time::now_ms()).unwrap();
    house.want_sort(&poor).unwrap();
    house.run(&poor, &[]).await.unwrap();
    assert!(
        !house
            .log_events()
            .unwrap()
            .iter()
            .any(|e| matches!(&e.body, Body::Told { key, .. } if key == "house.sorted"))
    );
    poor.mind.answers.lock().unwrap().push(answer.to_owned());
    house.run(&poor, &[]).await.unwrap();
    let index = std::fs::read_to_string(memory.join("MEMORY.md")).unwrap();
    assert!(
        !index.contains("(n1.md)") && !index.contains("(n2.md)"),
        "{index}"
    );
    assert!(index.contains("- [Note 4.](n4.md)"), "{index}");
    assert_eq!(index.lines().count(), sort::MANY - 1);
    assert!(memory.join("n1.md").is_file() && memory.join("n2.md").is_file());
    // Done: not again, and what was sorted out is not called lost.
    let run = house.run(&poor, &[]).await.unwrap();
    assert_eq!(poor.mind.seen.lock().unwrap().len(), 2);
    assert!(
        !run.said
            .iter()
            .any(|line| line.contains("not in the index")),
        "{run:?}"
    );
}
