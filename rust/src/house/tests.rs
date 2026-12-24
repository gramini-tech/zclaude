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
    assert!(
        house
            .heard("Fix the form, please.", &rig)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_budget_is_a_percent_of_what_was_used_since_the_last_run() {
    let row = |at: u64, request: &str| {
        json!({"at": at, "request": request,
               "usage": {"input": 1000, "cacheRead": 10_000, "cacheCreation": 800, "output": 200}})
    };
    let rows = [row(5, "a"), row(15, "a"), row(15, "other")];
    assert_eq!(weighted(&rows[0]), 4000);
    let replied = source(
        "s",
        &[Body::Replied {
            id: "r".into(),
            upto: 0,
            parts: vec![],
            stop: Stop::Done,
            request: Some("a".into()),
            kept: None,
        }],
    );
    let requests = requests_of(&replied.events);
    assert_eq!(budget_of(&rows, &requests, 10, 1), 40);
    assert_eq!(budget_of(&rows, &requests, 10, 0), 0);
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
        learn::standing_in(said),
        [
            "Always run python3 check.py after a change",
            "never push; ok"
        ]
    );
    assert_eq!(
        learn::standing_in("Do it now. It always failed."),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn a_long_standing_word_is_said_in_other_words_before_it_is_committed() {
    let (at, house, _home) = project();
    let said = "Always run python3 check.py after you change a file.";
    let sources = [source("s", &[owner(said), proof()])];
    let heard = house.heard(said, &rig(&[])).unwrap().unwrap();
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
