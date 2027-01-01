#![cfg(unix)]

use super::*;
use crate::harness::Models;
use crate::harness::desk::{Call, GONE};
use crate::harness::seen;
use crate::session::ask::allow;
use crate::session::daemon::Daemon;
use crate::session::event::Author;
use crate::session::event::Event;
use crate::session::event::RunEnd;
use crate::session::log::Writer;
use crate::session::log::testkit::opened;
use crate::session::reading::{Reading as _, State};

struct World {
    dir: tempfile::TempDir,
    home: Home,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("cdeck"));
        let cwd = crate::model::spelling::real(dir.path().join("work")).unwrap_or_else(|_| {
            std::fs::create_dir(dir.path().join("work")).unwrap();
            crate::model::spelling::real(dir.path().join("work")).unwrap()
        });
        testkit::program(dir.path(), &cwd, "s");
        let opened = Opened {
            cwd,
            harness: "claude-code".into(),
            ..opened("s")
        };
        drop(Writer::open(&home, opened).unwrap());
        Self { dir, home }
    }

    fn open(&self) -> (Arc<Journal>, Box<dyn Running>) {
        let journal = Arc::new(Journal::resume(&self.home, &"s".into()).unwrap());
        let running = ClaudeCode
            .open(Start {
                daemon: Daemon::of(Arc::clone(&journal)).0,
                journal: Arc::clone(&journal),
                live: Live::default(),
                place: Place::Headless,
                models: Models {
                    base: String::new(),
                    ticket: String::new(),
                    socket: None,
                    profile: None,
                    agent: None,
                },
                env: Env::from_pairs([("HOME", self.dir.path().to_str().unwrap())]),
                program: self.dir.path().join("fake"),
            })
            .unwrap();
        (journal, running)
    }

    fn args(&self) -> Vec<String> {
        let args = std::fs::read_to_string(self.dir.path().join("args")).unwrap();
        args.lines().map(str::to_owned).collect()
    }

    /// The events as whoever watches the session gets them.
    fn read(&self) -> Vec<Event> {
        let person = self.dir.path().to_str().unwrap();
        let env = Env::from_pairs([("HOME", person)]);
        seen::read(&self.home, &env, &"s".into()).unwrap()
    }
}

async fn give(journal: &Journal, running: &mut dyn Running, id: &str, what: What) {
    let order = Order {
        id: id.into(),
        by: Author::Owner {
            at: "console".into(),
        },
        what,
    };
    journal.take(&order).unwrap();
    running.order(&order).await.unwrap();
}

async fn say(journal: &Journal, running: &mut dyn Running, id: &str, words: &str) {
    give(
        journal,
        running,
        id,
        What::Say {
            content: vec![Block::text(words)],
        },
    )
    .await;
}

async fn until(journal: &Journal, met: impl Fn(&Journal) -> bool) {
    let mut grew = journal.follow();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !met(journal) {
            // What a program writes to a file makes no journal grow.
            let _ = tokio::time::timeout(Duration::from_millis(50), grew.changed()).await;
        }
    })
    .await
    .expect("it happens in time");
}

/// Wait for the ask, and allow what it is about.
async fn allow_it(journal: &Journal, running: &mut dyn Running) {
    until(journal, |j| !j.now().asks.is_empty()).await;
    let what = What::Answer {
        ask: journal.now().asks[0].id.clone(),
        value: allow(0),
    };
    give(journal, running, "o", what).await;
    until(journal, |j| j.unanswered().is_empty()).await;
}

fn last_end(events: &[Event]) -> &TurnEnd {
    let end = events.iter().rev().find_map(|e| match &e.body {
        Body::Ended { how, .. } => Some(how),
        _ => None,
    });
    end.unwrap()
}

#[tokio::test]
async fn a_turn_is_read_from_the_record_and_its_ask_is_answered_from_outside() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "list").await;
    until(&journal, |j| !j.now().asks.is_empty()).await;
    assert_eq!(journal.now().state.word(), "waiting");
    allow_it(&journal, running.as_mut()).await;
    let events = world.read();
    let kinds: Vec<String> = events
        .iter()
        .map(|e| {
            serde_json::to_value(e).unwrap()["event"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "opened", "said", "replied", "asked", "answered", "ran", "ended"
        ]
    );
    assert!(
        matches!(&events[5].body, Body::Ran { how: RunEnd::Ok, shown, .. } if shown == &[Block::text("a.txt")])
    );
    assert_eq!(last_end(&events), &TurnEnd::Done);
    assert!(world.args()[0].contains(&format!("--session-id {}", uuid_of("s"))));
}

#[tokio::test]
async fn what_its_record_had_before_it_was_said_is_not_waited_for() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "early").await;
    allow_it(&journal, running.as_mut()).await;
    let events = world.read();
    let took = events.last().unwrap().at_ms - events[4].at_ms;
    assert!(took < 1500, "{took} ms from the answer to the end");
    assert_eq!(world.args().len(), 1);
}

#[tokio::test]
async fn after_its_worker_died_the_turn_goes_on_in_the_same_session() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "list").await;
    until(&journal, |j| !j.now().asks.is_empty()).await;
    let old = journal.now().asks[0].id.clone();
    drop(running);
    drop(journal);
    let (journal, mut running) = loop {
        // The task of the first lets go of the log as it ends.
        tokio::time::sleep(Duration::from_millis(20)).await;
        if !log::is_live(&log::dir_of(&world.home, &"s".into()).unwrap()) {
            break world.open();
        }
    };
    until(&journal, |j| j.now().asks.iter().any(|a| a.id != old)).await;
    assert_eq!(
        journal.now().asks.len(),
        1,
        "the ask nobody waits for is closed"
    );
    // The fake names the last prompt it read, which is ours to go on with.
    allow_it(&journal, running.as_mut()).await;
    assert!(world.args()[1].contains(&format!("--resume {}", uuid_of("s"))));
    let replies = world
        .read()
        .iter()
        .filter(|e| matches!(e.body, Body::Replied { .. }))
        .count();
    assert_eq!(replies, 2, "nothing of the record is taken twice");
}

#[tokio::test]
async fn a_stop_ends_the_turn_and_an_end_says_why() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "hang").await;
    until(&journal, |j| j.now().seq >= 3).await;
    give(&journal, running.as_mut(), "o", What::Stop).await;
    until(&journal, |j| j.unanswered().is_empty()).await;
    assert_eq!(last_end(&world.read()), &TurnEnd::Stopped);
    say(&journal, running.as_mut(), "p2", "die").await;
    until(&journal, |j| j.unanswered().is_empty()).await;
    let events = world.read();
    let TurnEnd::Failed(fault) = last_end(&events) else {
        panic!("it failed")
    };
    assert_eq!(fault.what, "Claude Code ended. Not logged in");
}

#[test]
fn a_session_goes_on_in_claude_code_s_own_window_on_its_account() {
    let mut opened = Opened::here("s".into(), "claude-code", "/w".into());
    let uuid = uuid_of("s");
    let words = |opened: &Opened| ClaudeCode.goes_on_there(opened).unwrap().join(" ");
    let expected = format!("claude --on claude-code --resume {uuid}");
    assert_eq!(words(&opened), expected);
    opened.profile = Some("work".into());
    let expected = format!("work --on claude-code --resume {uuid}");
    assert_eq!(words(&opened), expected);
}

#[test]
fn a_name_there_is_a_version_4_uuid_and_always_the_same() {
    let uuid = uuid_of("s");
    assert_eq!(uuid, uuid_of("s"));
    assert_ne!(uuid, uuid_of("t"));
    assert_eq!((uuid.len(), &uuid[14..15]), (36, "4"));
    assert!("89ab".contains(&uuid[19..20]));
}

#[tokio::test]
async fn what_is_set_goes_to_the_program_that_runs_and_to_every_later_one() {
    let world = World::new();
    let (journal, mut running) = world.open();
    let set = |all: &[(&str, &str)]| What::Set {
        values: all
            .iter()
            .map(|(key, word)| ((*key).to_owned(), json!(word)))
            .collect(),
    };
    // Nothing runs yet: it is started with it.
    give(
        &journal,
        running.as_mut(),
        "s1",
        set(&[("mode", "plan"), ("effort", "low")]),
    )
    .await;
    say(&journal, running.as_mut(), "p", "hang").await;
    until(&journal, |j| j.now().seq >= 4).await;
    let args = world.args();
    assert!(
        args[0].contains("--effort low --permission-mode plan"),
        "{args:?}"
    );
    assert!(!args[0].contains("--model"), "{args:?}");
    give(
        &journal,
        running.as_mut(),
        "s2",
        set(&[("tier", "T1"), ("effort", "max"), ("mode", "bypass")]),
    )
    .await;
    let refused = |j: &Journal| {
        let events = j.events().unwrap();
        events.iter().any(|event| {
            matches!(&event.body, Body::Told { key, text, .. }
            if key == "set.mode" && text == "mode was not set: not here")
        })
    };
    let set = world.dir.path().join("set");
    let told = || std::fs::read_to_string(&set).unwrap_or_default();
    // The no may come before the program has written down what it was told after that.
    until(&journal, |j| refused(j) && told().lines().count() == 3).await;
    let told = told();
    for part in [
        r#""subtype":"set_model","model":"fable""#,
        r#""subtype":"apply_flag_settings","settings":{"effortLevel":"max"}"#,
        r#""subtype":"set_permission_mode","mode":"bypassPermissions""#,
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
}

#[test]
fn images_and_pdfs_are_sent_as_what_they_are_and_the_rest_as_words() {
    let world = World::new();
    let journal = Journal::resume(&world.home, &"s".into()).unwrap();
    let file = |bytes: &[u8]| Block::Image {
        pile: journal.piles().keep(bytes).unwrap(),
        alt: "x".to_owned(),
    };
    let said = [
        Block::text("look"),
        file(b"%PDF-1.7"),
        file(b"\xff\xd8\xff"),
        file(b"?"),
    ];
    let sent = content_of(&said, &journal);
    let kinds: Vec<_> = sent.iter().map(|block| &block["type"]).collect();
    assert_eq!(kinds, ["text", "document", "image", "text"]);
    assert_eq!(sent[1]["source"]["media_type"], "application/pdf");
}

#[tokio::test]
async fn a_subagent_of_its_own_is_at_work_until_its_answer_is_said() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "helped").await;
    until(&journal, |j| j.now().children == 1).await;
    until(&journal, |j| j.now().children == 0).await;
    // What tells the program of it is in its record as said, and ends with the turn that it began.
    let is_end =
        |event: Option<&Event>| event.is_some_and(|event| matches!(event.body, Body::Ended { .. }));
    until(&journal, |j| is_end(j.events().unwrap().last())).await;
    let events = world.read();
    let is_told =
        |event: &Event| matches!(&event.body, Body::Said { by, .. } if *by == Author::Harness);
    assert!(events.iter().any(is_told), "{events:?}");
    let state = |events: &[Event]| Glance::of(events).out().state;
    let (_, before) = events.split_last().unwrap();
    assert_ne!(state(before), State::Idle, "it is at work until then");
    assert_eq!(state(&events), State::Idle);
    let at = |what: &dyn Fn(&Body) -> bool| events.iter().position(|e| what(&e.body)).unwrap();
    let ended = at(&|body| matches!(body, Body::Ended { .. }));
    let answer = at(&|body| {
        matches!(body, Body::Replied { parts, .. }
            if parts.iter().any(|part| matches!(part, Part::Text { text, .. } if text == "plum")))
    });
    let told =
        |n: u64| at(&move |body| matches!(body, Body::Told { value, .. } if *value == json!(n)));
    assert!(told(1) < ended, "its turn is over and the work is not");
    assert!(ended < answer && answer < told(0), "all is said by then");
}

#[tokio::test]
async fn subagents_are_gone_with_the_program_that_had_them() {
    let world = World::new();
    let journal = Journal::resume(&world.home, &"s".into()).unwrap();
    let left = crate::native::facts::tell("helpers", json!(2), String::new(), None);
    journal.append(left).unwrap();
    assert_eq!(journal.now().children, 2);
    drop(journal);
    let (journal, _running) = world.open();
    until(&journal, |j| j.now().children == 0).await;
}

#[tokio::test]
async fn it_reaches_the_fleet_through_a_server_of_ours_as_long_as_its_session_is_open() {
    let world = World::new();
    let (journal, mut running) = world.open();
    say(&journal, running.as_mut(), "p", "hang").await;
    until(&journal, |_| {
        world.dir.path().join("seat").exists() && world.dir.path().join("args").exists()
    })
    .await;
    let args = world.args().remove(0);
    for flag in [
        r#"--mcp-config={"mcpServers":{"cdeck-fleet":"#,
        "--allowedTools=mcp__cdeck-fleet",
    ] {
        assert!(args.contains(flag), "{flag} is not in {args}");
    }
    let at = std::fs::read_to_string(world.dir.path().join("seat")).unwrap();
    let calls = |input: Value| {
        let call = Call {
            fleet: "tell".to_owned(),
            input,
        };
        let at = at.clone();
        crate::model::pool::begin(move || call.passed_on(Some(&at)))
    };
    let said = calls(json!({ "to": "owner", "text": "Half is done." }))
        .await
        .unwrap();
    assert!(said.is_ok(), "{said:?}");
    assert_eq!(journal.now().rang.unwrap().text, "Half is done.");
    let allow = json!({ "to": "den/t1", "question": "q", "allow": "Run: ./build" });
    assert!(
        calls(allow).await.unwrap().is_err(),
        "no gate of ours has judged it"
    );
    drop(running);
    let late = calls(json!({ "to": "owner", "text": "x" })).await.unwrap();
    assert_eq!(late, Err(GONE.to_owned()));
}
