//! The whole harness against the fake agent as a real program, started under a stand-in for
//! `cdeck keep`: what is checked is the session's log, and what the agent was sent.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::fake;
use super::{Agent, FACTS, SESSION};
use crate::harness::{Harness as _, Models, Place, Running, Start, Steer};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ask::{Scope, Want, allow};
use crate::session::block::{Block, StepState};
use crate::session::daemon::Daemon;
use crate::session::event::{Author, Body, Event, Opened, Part, RunEnd, Stop, TurnEnd};
use crate::session::journal::Journal;
use crate::session::live::{DeltaOf, Live};
use crate::session::log::testkit::opened;
use crate::session::log::{self, Writer};
use crate::session::order::{Order, What};

struct World {
    dir: tempfile::TempDir,
    home: Home,
    cwd: PathBuf,
    live: Live,
}

impl World {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("cdeck"));
        std::fs::create_dir_all(dir.path().join("work").join(".git")).unwrap();
        let cwd = crate::model::spelling::real(dir.path().join("work")).unwrap();
        fake::program(dir.path());
        let opened = Opened {
            cwd: cwd.clone(),
            harness: "fake".into(),
            ..opened("s")
        };
        drop(Writer::open(&home, opened).unwrap());
        let world = Self {
            dir,
            home,
            cwd,
            live: Live::default(),
        };
        world.set_mode(mode);
        world
    }

    /// What the agent does at its next prompt.
    fn set_mode(&self, mode: &str) {
        std::fs::write(self.dir.path().join("mode"), mode).unwrap();
    }

    /// What the person's settings say, in Claude Code's own file.
    fn settings(&self, text: &str) {
        let at = self.dir.path().join(".claude");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("settings.json"), text).unwrap();
    }

    fn agent(&self) -> Agent {
        Agent::of(row()).with_program(self.dir.path().join("agent"))
    }

    fn env(&self) -> Env {
        Env::from_pairs([
            ("HOME", self.dir.path().to_str().unwrap()),
            ("PATH", "/usr/bin:/bin"),
        ])
    }

    fn start(&self, journal: &Arc<Journal>) -> Start {
        Start {
            daemon: Daemon::of(Arc::clone(journal)).0,
            journal: Arc::clone(journal),
            live: self.live.clone(),
            place: Place::Headless,
            models: Models {
                base: String::new(),
                ticket: String::new(),
                socket: None,
                profile: None,
                agent: None,
            },
            env: self.env(),
            program: crate::native::tools::testkit::program(self.dir.path()),
        }
    }

    fn open(&self, journal: &Arc<Journal>) -> Box<dyn Running> {
        self.agent().open(self.start(journal)).unwrap()
    }

    fn events(&self) -> Vec<Event> {
        log::read(&self.home, &"s".into(), 0).unwrap()
    }

    /// Everything the agent was sent, and the answers it got.
    fn seen(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("seen"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn said(&self, words: &str) -> bool {
        self.seen().iter().any(|message| {
            message
                .pointer("/params/prompt/0/text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains(words))
        })
    }

    fn agent_is_alive(&self) -> bool {
        std::fs::read_to_string(self.dir.path().join("pid"))
            .ok()
            .and_then(|pid| pid.trim().parse::<i32>().ok())
            .is_some_and(|pid| {
                std::process::Command::new("/bin/kill")
                    .args(["-0", &pid.to_string()])
                    .status()
                    .is_ok_and(|status| status.success())
            })
    }
}

fn row() -> super::rows::Row {
    super::rows::Row {
        id: "fake".to_owned(),
        name: "Fake agent".to_owned(),
        program: "fake-agent".to_owned(),
        args: vec![],
        sign_in: vec!["fake-agent".to_owned(), "login".to_owned()],
        isolation: Some(super::rows::Isolate {
            variable: "FAKE_AGENT_HOME".to_owned(),
            under: String::new(),
        }),
        usage: vec![],
        off: true,
        install: "Install it with `npm i -g fake-agent`.".to_owned(),
        source: "a test".to_owned(),
    }
}

fn row_of(id: &str) -> &'static super::rows::Row {
    let agent = super::all().iter().find(|agent| agent.row().id == id);
    agent.unwrap().row()
}

fn journal(home: &Home) -> Arc<Journal> {
    Arc::new(Journal::resume(home, &"s".into()).unwrap())
}

async fn give(journal: &Journal, running: &mut dyn Running, what: What) {
    let order = Order {
        id: format!("o{}", journal.now().seq).as_str().into(),
        by: Author::Owner {
            at: "console".into(),
        },
        what,
    };
    journal.take(&order).unwrap();
    running.order(&order).await.unwrap();
}

async fn say(journal: &Journal, running: &mut dyn Running, words: &str) {
    give(
        journal,
        running,
        What::Say {
            content: vec![Block::text(words)],
        },
    )
    .await;
}

async fn set(journal: &Journal, running: &mut dyn Running, key: &str, value: Value) {
    give(
        journal,
        running,
        What::Set {
            values: BTreeMap::from([(key.to_owned(), value)]),
        },
    )
    .await;
}

/// Until the log says so.
async fn until(journal: &Journal, met: impl Fn(&Journal) -> bool) {
    let mut grew = journal.follow();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !met(journal) {
            grew.changed().await.unwrap();
        }
    })
    .await
    .expect("it happens in time");
}

/// Until something outside the log says so (what the agent was sent).
async fn wait_for(met: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !met() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it happens in time");
}

fn ended(events: &[Event]) -> Option<&TurnEnd> {
    events.iter().rev().find_map(|event| match &event.body {
        Body::Ended { how, .. } => Some(how),
        _ => None,
    })
}

async fn done(journal: &Journal) {
    until(journal, |journal| {
        journal.unanswered().is_empty()
            && journal
                .events()
                .is_ok_and(|events| ended(&events).is_some())
    })
    .await;
}

fn told<'a>(events: &'a [Event], key: &str) -> Option<&'a Value> {
    events.iter().rev().find_map(|event| match &event.body {
        Body::Told { key: of, value, .. } if of == key => Some(value),
        _ => None,
    })
}

/// The agent's process ends once nothing of ours holds it.
async fn ends(world: &World) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while world.agent_is_alive() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the agent is ended");
}

#[tokio::test]
async fn a_turn_is_written_from_the_agent_s_words_and_its_session_is_kept() {
    let world = World::new("");
    let journal = journal(&world.home);
    let mut words = world.live.follow();
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "first").await;
    done(&journal).await;
    let events = world.events();
    assert_eq!(ended(&events), Some(&TurnEnd::Done));
    // Without a login nothing is set for the agent: its own login serves.
    assert_eq!(told(&events, FACTS).unwrap()["version"], "");
    let (parts, stop) = events
        .iter()
        .rev()
        .find_map(|event| match &event.body {
            Body::Replied { parts, stop, .. } => Some((parts, stop)),
            _ => None,
        })
        .unwrap();
    assert_eq!(stop, &Stop::Done);
    assert!(matches!(&parts[0], Part::Text { text } if text == "Hello there."));
    assert_eq!(told(&events, SESSION).unwrap(), &json!("fake-1"));
    let facts = told(&events, FACTS).unwrap();
    assert_eq!(facts["models"][1]["id"], "model-b");
    assert_eq!(facts["name"], "Fake agent");
    let new = world
        .seen()
        .into_iter()
        .find(|message| message["method"] == "session/new")
        .unwrap();
    assert_eq!(new["params"]["cwd"], json!(world.cwd.to_string_lossy()));
    drop(running);
    let mut said = Vec::new();
    while let Ok(delta) = words.try_recv() {
        if let DeltaOf::Text(text) = delta.of {
            said.push(text);
        }
    }
    assert_eq!(said, ["Hello ", "there."]);
    assert!(matches!(
        world.agent().can(Place::Terminal),
        crate::harness::Can {
            steer: Steer::NextTurn,
            compact: false,
            ..
        }
    ));
}

#[tokio::test]
async fn asks_reach_the_person_and_each_is_answered_once() {
    let world = World::new("ask2");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "list the files").await;
    let mut answered: Vec<crate::session::ids::AskId> = Vec::new();
    let latest = |journal: &Journal| {
        journal.events().ok().and_then(|events| {
            events.iter().rev().find_map(|event| match &event.body {
                Body::Asked(ask) => Some(ask.clone()),
                _ => None,
            })
        })
    };
    for _ in 0..2 {
        until(&journal, |journal| {
            latest(journal).is_some_and(|ask| {
                !answered.contains(&ask.id)
                    && journal.now().asks.iter().any(|open| open.id == ask.id)
            })
        })
        .await;
        let ask = latest(&journal).unwrap();
        match &ask.want {
            Want::Permit { grants } => {
                // Only "Allow once" is offered: nothing that outlives the call.
                assert_eq!(grants.len(), 1, "{grants:?}");
                assert_eq!(grants[0].label, "Allow once");
                assert_eq!(grants[0].scope, Scope::Once);
            }
            other => panic!("{other:?}"),
        }
        assert!(ask.title.starts_with("Run `ls`"), "{}", ask.title);
        give(
            &journal,
            running.as_mut(),
            What::Answer {
                ask: ask.id.clone(),
                value: allow(0),
            },
        )
        .await;
        answered.push(ask.id);
    }
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Done));
    let answers: Vec<Value> = world
        .seen()
        .iter()
        .filter(|message| matches!(message.get("id"), Some(Value::String(id)) if id == "p0" || id == "p1"))
        .cloned()
        .collect();
    assert_eq!(answers.len(), 2);
    for answer in &answers {
        assert_eq!(answer["result"]["outcome"]["optionId"], "allow-once");
    }
    assert!(world
        .events()
        .iter()
        .any(|event| matches!(&event.body, Body::Ran { how: RunEnd::Ok, call, .. } if call.as_str() == "c1")));
    drop(running);
}

#[tokio::test]
async fn a_permission_a_rule_refuses_never_reaches_the_person() {
    let world = World::new("ask");
    world.settings(r#"{"permissions":{"deny":["Bash"]}}"#);
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "list the files").await;
    done(&journal).await;
    let events = world.events();
    assert_eq!(ended(&events), Some(&TurnEnd::Done));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.body, Body::Asked(_)))
    );
    // The call is in the log as told of, then as refused and why.
    assert!(events.iter().any(|event| matches!(&event.body,
        Body::Replied { parts, .. } if parts.iter().any(|part| matches!(part, Part::Call(call) if call.id.as_str() == "c1")))));
    let refused = events.iter().find_map(|event| match &event.body {
        Body::Ran {
            how: RunEnd::Denied(why),
            ..
        } => Some(why),
        _ => None,
    });
    assert!(refused.unwrap().contains("refuses it"), "{refused:?}");
    let answer = world
        .seen()
        .into_iter()
        .find(|message| message["id"] == "p0")
        .unwrap();
    assert_eq!(answer["result"]["outcome"]["optionId"], "reject-once");
    drop(running);
}

#[tokio::test]
async fn a_stop_cancels_the_turn_and_what_ignores_it_is_ended() {
    let world = World::new("hang");
    let journal = journal(&world.home);
    let mut running = world
        .agent()
        .with_grace(Duration::from_millis(400))
        .open(world.start(&journal))
        .unwrap();
    say(&journal, running.as_mut(), "go").await;
    wait_for(|| world.said("go")).await;
    give(&journal, running.as_mut(), What::Stop).await;
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Stopped));
    assert!(
        world
            .seen()
            .iter()
            .any(|message| message["method"] == "session/cancel")
    );
    drop(running);
    ends(&world).await;
}

#[tokio::test]
async fn a_stop_covers_what_waits_too_and_the_next_word_goes_on() {
    let world = World::new("cancel");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "one").await;
    wait_for(|| world.said("one")).await;
    say(&journal, running.as_mut(), "two").await;
    give(&journal, running.as_mut(), What::Stop).await;
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Stopped));
    world.set_mode("");
    say(&journal, running.as_mut(), "three").await;
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Done));
    assert!(world.said("three"));
    assert!(!world.said("two"), "what was stopped is not sent after all");

    // Something new is said before the stopped turn has ended.
    world.set_mode("cancel");
    say(&journal, running.as_mut(), "four").await;
    wait_for(|| world.said("four")).await;
    say(&journal, running.as_mut(), "five").await;
    give(&journal, running.as_mut(), What::Stop).await;
    world.set_mode("");
    say(&journal, running.as_mut(), "six").await;
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Done));
    assert!(world.said("six"));
    assert!(!world.said("five"), "nor when more is said");
    drop(running);
}

#[tokio::test]
async fn silence_is_a_fault_and_the_agent_is_ended() {
    let world = World::new("silent");
    let journal = journal(&world.home);
    let mut running = world
        .agent()
        .with_idle(Duration::from_millis(600))
        .open(world.start(&journal))
        .unwrap();
    say(&journal, running.as_mut(), "anyone").await;
    done(&journal).await;
    let events = world.events();
    let Some(TurnEnd::Failed(fault)) = ended(&events) else {
        panic!("{:?}", ended(&events))
    };
    assert!(fault.what.contains("said nothing"), "{}", fault.what);
    assert!(fault.next.contains("Say anything"), "{}", fault.next);
    drop(running);
    ends(&world).await;
}

#[tokio::test]
async fn a_dead_agent_is_a_fault_with_its_last_words() {
    let world = World::new("die");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "go").await;
    done(&journal).await;
    let events = world.events();
    let Some(TurnEnd::Failed(fault)) = ended(&events) else {
        panic!("{:?}", ended(&events))
    };
    assert!(fault.what.contains("ended in the middle"), "{}", fault.what);
    assert!(fault.what.contains("Not logged in"), "{}", fault.what);
    // What it said before it died is kept, as cut short.
    assert!(events.iter().any(|event| matches!(&event.body,
        Body::Replied { parts, stop: Stop::Cut, .. }
            if matches!(&parts[0], Part::Text { text } if text == "partial"))));
    drop(running);
}

#[tokio::test]
async fn a_sign_in_needed_is_a_fault_with_the_command_and_the_next_word_starts_again() {
    let world = World::new("signin");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "go").await;
    done(&journal).await;
    let fault = match ended(&world.events()) {
        Some(TurnEnd::Failed(fault)) => fault.clone(),
        other => panic!("{other:?}"),
    };
    assert!(fault.what.contains("not signed in"), "{}", fault.what);
    assert!(fault.next.contains("`fake-agent login`"), "{}", fault.next);
    assert!(!world.seen().iter().any(|message| {
        message["method"]
            .as_str()
            .is_some_and(|method| method.contains("authenticate"))
    }));
    world.set_mode("");
    say(&journal, running.as_mut(), "now").await;
    done(&journal).await;
    let events = world.events();
    assert_eq!(ended(&events), Some(&TurnEnd::Done));
    drop(running);
}

#[tokio::test]
async fn the_next_worker_loads_the_session_the_agent_kept() {
    let world = World::new("");
    let before = journal(&world.home);
    let mut first = world.open(&before);
    say(&before, first.as_mut(), "first").await;
    done(&before).await;
    drop(first);
    wait_for(|| Arc::strong_count(&before) == 1).await;
    drop(before);
    let again = journal(&world.home);
    let mut second = world.open(&again);
    say(&again, second.as_mut(), "second").await;
    done(&again).await;
    let seen = world.seen();
    assert_eq!(
        seen.iter()
            .filter(|message| message["method"] == "session/load")
            .count(),
        1
    );
    assert_eq!(
        seen.iter()
            .filter(|message| message["method"] == "session/new")
            .count(),
        1
    );
    let events = world.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.body, Body::Told { key, .. } if key == SESSION))
            .count(),
        1
    );
    // The replayed history is not written as if said now.
    assert!(!events.iter().any(|event| matches!(&event.body,
        Body::Replied { parts, .. } if parts.iter().any(|part| matches!(part, Part::Text { text } if text.contains("OLD HISTORY"))))));
    drop(second);
}

#[tokio::test]
async fn a_session_the_agent_lost_is_replaced_by_one_told_what_was_said() {
    let world = World::new("");
    let journal = journal(&world.home);
    let mut first = world.open(&journal);
    say(&journal, first.as_mut(), "remember this").await;
    done(&journal).await;
    drop(first);
    world.set_mode("lost");
    let mut second = world.open(&journal);
    say(&journal, second.as_mut(), "and this").await;
    done(&journal).await;
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Done));
    let carried = world
        .seen()
        .into_iter()
        .find(|message| {
            message["method"] == "session/prompt"
                && message
                    .pointer("/params/prompt/0/text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains("began in this folder"))
        })
        .map(|message| {
            message["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .unwrap();
    assert!(carried.contains("1. remember this"), "{carried}");
    assert!(carried.contains("It replied:\nHello there."), "{carried}");
    drop(second);
}

#[tokio::test]
async fn an_unknown_update_is_kept_whole_and_a_plan_is_steps() {
    let world = World::new("unknown");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "go").await;
    done(&journal).await;
    let events = world.events();
    let kept = told(&events, "agent.update").unwrap();
    assert_eq!(kept["kind"], "moon_phase");
    assert_eq!(kept["of"]["phase"], "waxing");
    world.set_mode("plan");
    say(&journal, running.as_mut(), "again").await;
    done(&journal).await;
    let events = world.events();
    let plan = told(&events, "plan").unwrap();
    let Block::Steps { steps } = serde_json::from_value(plan.clone()).unwrap() else {
        panic!("steps: {plan}")
    };
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].state, StepState::Done);
    assert_eq!(steps[1].state, StepState::Running);
    drop(running);
}

#[tokio::test]
async fn files_are_read_and_written_through_the_gate() {
    let world = World::new("read");
    std::fs::write(world.cwd.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "read it").await;
    done(&journal).await;
    let answer = world
        .seen()
        .into_iter()
        .find(|message| message["id"] == "r1")
        .unwrap();
    assert_eq!(answer["result"]["content"], "two\n");

    // Plan mode: a change is refused without asking.
    world.set_mode("write");
    set(&journal, running.as_mut(), "mode", json!("plan")).await;
    say(&journal, running.as_mut(), "make it").await;
    done(&journal).await;
    assert!(!world.cwd.join("made.txt").exists());
    let answer = world
        .seen()
        .into_iter()
        .find(|message| message["id"] == "w1")
        .unwrap();
    assert_eq!(answer["error"]["code"], -32603);

    // Edits are allowed: it is written.
    set(&journal, running.as_mut(), "mode", json!("edits")).await;
    say(&journal, running.as_mut(), "make it now").await;
    done(&journal).await;
    assert_eq!(
        std::fs::read_to_string(world.cwd.join("made.txt")).unwrap(),
        "made\n"
    );
    drop(running);
}

#[tokio::test]
async fn the_model_and_the_agent_s_own_options_are_set_with_it() {
    let world = World::new("");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "start").await;
    done(&journal).await;
    set(&journal, running.as_mut(), "model", json!("model-b")).await;
    set(&journal, running.as_mut(), "effort", json!("high")).await;
    wait_for(|| {
        world
            .seen()
            .iter()
            .any(|message| message["method"] == "session/set_config_option")
    })
    .await;
    let seen = world.seen();
    let model = seen
        .iter()
        .find(|message| message["method"] == "session/set_model")
        .unwrap();
    assert_eq!(model["params"]["modelId"], "model-b");
    let option = seen
        .iter()
        .find(|message| message["method"] == "session/set_config_option")
        .unwrap();
    assert_eq!(option["params"]["value"], "high");
    assert!(world.events().iter().any(|event| matches!(&event.body,
        Body::Set { values } if values.get("model") == Some(&json!("model-b")))));
    drop(running);
}

#[tokio::test]
async fn what_is_said_during_a_turn_waits_for_the_next_one() {
    let world = World::new("slow");
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "one").await;
    wait_for(|| world.said("one")).await;
    say(&journal, running.as_mut(), "two").await;
    done(&journal).await;
    // The turn that had more waiting did not end the work: one end names both.
    let events = world.events();
    let ends: Vec<usize> = events
        .iter()
        .filter_map(|event| match &event.body {
            Body::Ended { said, .. } => Some(said.len()),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [2]);
    let seen = world.seen();
    let prompts: Vec<&Value> = seen
        .iter()
        .filter(|message| message["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 2);
    let text = |at: usize| {
        prompts[at]
            .pointer("/params/prompt/0/text")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned()
    };
    assert!(text(0).contains("one"));
    assert!(text(1).contains("two"));
    assert_eq!(ended(&world.events()), Some(&TurnEnd::Done));
    drop(running);
}

#[test]
fn ready_says_what_is_missing_and_what_installs_it() {
    let env = Env::from_pairs([("PATH", "/nonexistent")]);
    let fault = Agent::of(row()).ready(Place::Headless, &env).err().unwrap();
    assert!(
        fault.what.contains("Fake agent is not installed here."),
        "{fault}"
    );
    assert!(fault.next.contains("npm i -g fake-agent"), "{}", fault.next);
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("fake-agent");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    assert!(
        Agent::of(row())
            .with_program(program)
            .ready(Place::Headless, &env)
            .is_ok()
    );
}

#[test]
fn every_row_is_a_harness_and_only_what_is_offered_is_offered() {
    assert_eq!(super::all().len(), 10, "the table's rows");
    assert_eq!(super::harnesses().len(), 1, "only one is offered");
    assert_eq!(super::harnesses()[0].id(), "agy");
    assert_eq!(
        super::all().iter().filter(|agent| agent.offered()).count(),
        1
    );
    assert!(super::find("copilot").is_some_and(|found| found.id() == "copilot"));
    assert!(super::find("nobody").is_none());
    assert!(row_of("kiro").off);
}

#[tokio::test]
async fn a_session_on_a_login_that_is_gone_is_not_opened() {
    let world = World::new("");
    let opened = Opened {
        cwd: world.cwd.clone(),
        harness: "fake".into(),
        profile: Some("work".to_owned()),
        ..opened("login")
    };
    drop(Writer::open(&world.home, opened).unwrap());
    let journal = Arc::new(Journal::resume(&world.home, &"login".into()).unwrap());
    let fault = world.agent().open(world.start(&journal)).err().unwrap();
    assert!(fault.what.contains("login work"), "{}", fault.what);
    assert!(
        fault.next.contains("cdeck account agent fake work"),
        "{}",
        fault.next
    );
}

#[tokio::test]
async fn a_session_with_a_login_starts_the_agent_on_its_root() {
    let world = World::new("");
    let root = world.dir.path().join("logins").join("one");
    let store = world.home.root().join("harness");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(
        store.join("logins.json"),
        json!({ "logins": [{ "agent": "fake", "profile": "work", "machine": "here", "root": root }] }).to_string(),
    )
    .unwrap();
    let opened = Opened {
        cwd: world.cwd.clone(),
        harness: "fake".into(),
        profile: Some("work".to_owned()),
        ..opened("login")
    };
    drop(Writer::open(&world.home, opened).unwrap());
    let journal = Arc::new(Journal::resume(&world.home, &"login".into()).unwrap());
    let mut running = world.agent().open(world.start(&journal)).unwrap();
    // The agent ran with the login's variable set to its root.
    say(&journal, running.as_mut(), "go").await;
    done(&journal).await;
    let events = journal.events().unwrap();
    assert_eq!(ended(&events), Some(&TurnEnd::Done));
    assert_eq!(
        told(&events, FACTS).unwrap()["version"],
        json!(root.to_string_lossy())
    );
    drop(running);
}

#[tokio::test]
async fn an_agent_is_given_our_server_and_what_it_calls_there_goes_through_the_gate() {
    let world = World::new("");
    world.settings(r#"{"permissions":{"deny":["Read(secret.txt)"]}}"#);
    std::fs::write(world.cwd.join("secret.txt"), "x").unwrap();
    std::fs::write(world.cwd.join("open.txt"), "x").unwrap();
    let journal = journal(&world.home);
    let mut running = world.open(&journal);
    say(&journal, running.as_mut(), "first").await;
    done(&journal).await;
    let seen = world.seen();
    let new = seen.iter().find(|m| m["method"] == "session/new").unwrap();
    let server = new["params"]["mcpServers"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(
        (&server["name"], &server["args"]),
        (&json!("cdeck-fleet"), &json!(["mcp", "fleet"]))
    );
    let at = server["env"][0]["value"].as_str().unwrap().to_owned();
    let tell = |file: &str| {
        let input = json!({ "to": "owner", "text": "Look.", "files": [file] });
        let call = crate::harness::desk::Call {
            fleet: "tell".to_owned(),
            input,
        };
        let at = at.clone();
        crate::model::pool::begin(move || call.passed_on(Some(&at)))
    };
    let refused = tell("secret.txt").await.unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(journal.now().rang, None);
    let said = tell("open.txt").await.unwrap();
    assert!(said.is_ok(), "{said:?}");
    assert_eq!(journal.now().rang.unwrap().text, "Look.");
    drop(running);
}
