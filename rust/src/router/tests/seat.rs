//! A Claude Code that a person runs in a window of their own, as the deck has it: what happens
//! there is read, what is said or answered from elsewhere arrives there, and a session is one
//! whoever goes on with it.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::deck_contract::{Machine, TOKEN, is, kinds};
use crate::harness::Place;
use crate::harness::desk::{Call, GONE};
use crate::harness::seat::{Dialog, Hands, Input, Seat, Taken};
use crate::harness::slug_of;
use crate::model::door;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::router_state::{RouterState, hostname};
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::log::{self, Writer};

const UUID: &str = "11111111-2222-4333-8444-555555555555";

/// The window: what its box holds, what was typed and which keys were pressed.
struct Window {
    place: Place,
    holds: Mutex<Input>,
    told: Mutex<Vec<String>>,
    pressed: Mutex<Vec<u8>>,
}

impl Hands for Window {
    fn place(&self) -> Place {
        self.place
    }

    fn input(&self) -> Input {
        self.holds.lock().unwrap().clone()
    }

    fn tell(&self, words: &str) -> bool {
        self.told.lock().unwrap().push(words.to_owned());
        true
    }

    fn press(&self, keys: &'static [u8]) {
        self.pressed.lock().unwrap().extend_from_slice(keys);
    }

    /// A question goes with its answer.
    fn settle(&self, on: &Dialog, keys: &'static [u8]) -> bool {
        let mut holds = self.holds.lock().unwrap();
        let is_there = *holds == Input::Asks(on.clone());
        if is_there {
            *holds = Input::Away;
            self.press(keys);
        }
        is_there
    }
}

struct World {
    machine: Machine,
    window: Arc<Window>,
    at: String,
    taken: Option<Taken>,
}

impl World {
    async fn new(place: Place) -> Self {
        let machine = Machine::new().await;
        let home = Home::at(machine.dir.path().join("cdeck"));
        let port = machine.url.rsplit_once(':').unwrap().1.parse().unwrap();
        RouterState {
            pid: std::process::id(),
            port,
            token: TOKEN.into(),
            host: hostname(),
            started_at_ms: 1,
        }
        .write(&home)
        .unwrap();
        let mut world = Self {
            machine,
            window: Arc::new(Window {
                place,
                holds: Mutex::new(Input::Free),
                told: Mutex::default(),
                pressed: Mutex::default(),
            }),
            at: String::new(),
            taken: None,
        };
        world.launch(&home);
        world
    }

    fn launch(&mut self, home: &Home) {
        let person = self.machine.dir.path().to_str().unwrap();
        let env = Env::from_pairs([("HOME", person)]);
        let seat = Seat::new(home, &env, "/bin/cdeck".as_ref(), "claude").unwrap();
        self.at = seat.var().1;
        self.taken = Some(seat.take(Arc::<Window>::clone(&self.window)));
    }

    async fn leave(&mut self) {
        let taken = self.taken.take().unwrap();
        crate::model::pool::begin(move || taken.leave())
            .await
            .unwrap();
    }

    fn record(&self, uuid: &str) -> PathBuf {
        let slug = slug_of(&self.machine.work().to_string_lossy());
        let folder = self.machine.dir.path().join(".claude/projects").join(slug);
        std::fs::create_dir_all(&folder).unwrap();
        folder.join(format!("{uuid}.jsonl"))
    }

    fn put(&self, uuid: &str, line: &Value) {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.record(uuid))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    /// The person's prompt, as the record gets it.
    fn prompt(&self, uuid: &str, id: &str, words: &str) {
        self.put(
            uuid,
            &json!({"type":"user","uuid":id,"timestamp":"2026-01-02T03:04:05.000Z",
                "origin":{"kind":"human"},"message":{"role":"user","content":words}}),
        );
    }

    fn reply(&self, uuid: &str, block: &Value, stop: &str) {
        self.put(
            uuid,
            &json!({"type":"assistant","uuid":"r","requestId":"q","timestamp":"2026-01-02T03:05:00.000Z",
                "message":{"id":"m1","stop_reason":stop,"content":[block]}}),
        );
    }

    /// What a hook prints.
    async fn hook(&self, uuid: &str, event: &str, mut more: Value) -> String {
        more["session_id"] = uuid.into();
        more["hook_event_name"] = event.into();
        more["cwd"] = json!(self.machine.work());
        more["transcript_path"] = json!(self.record(uuid));
        let at = self.at.clone();
        let said = crate::model::pool::begin(move || door::call(&at, more));
        String::from_utf8(said.await.unwrap().unwrap()).unwrap()
    }

    /// The session, once it is there.
    async fn shown(&self, uuid: &str, met: impl Fn(&Value) -> bool) -> Value {
        let mut last = (0, Value::Null);
        for _ in 0..400 {
            let (status, shown) = self
                .machine
                .call("GET", &format!("sessions/{uuid}"), TOKEN, &Value::Null)
                .await;
            if status == 200 && met(&shown) {
                return shown;
            }
            last = (status, shown);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("it does not come to that: {last:?}")
    }
}

fn state(word: &'static str) -> impl Fn(&Value) -> bool {
    move |shown| shown["now"]["state"] == word
}

fn text(words: &str) -> Value {
    json!({"type":"text","text":words})
}

fn call(id: &str, command: &str) -> Value {
    json!({"type":"tool_use","id":id,"name":"Bash","input":{"command":command}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_happens_in_a_window_is_read_and_what_is_said_on_the_deck_is_typed_there() {
    let mut world = World::new(Place::Terminal).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    let shown = world
        .shown(UUID, |shown| shown["place"] == "terminal")
        .await;
    assert_eq!(shown["can"]["rewind"], "only_there");

    world.prompt(UUID, "u1", "hello");
    world.shown(UUID, state("working")).await;
    world.reply(UUID, &text("Hi."), "end_turn");
    world
        .hook(UUID, "Stop", json!({"last_assistant_message":"Hi."}))
        .await;
    world.shown(UUID, state("idle")).await;

    assert_eq!(world.machine.say(UUID, "p1", "and\nmore\u{1b}").await, 200);
    assert_eq!(*world.window.told.lock().unwrap(), ["and\nmore"]);
    world.prompt(UUID, "u2", "and\n more");
    world.reply(UUID, &text("More."), "end_turn");
    world
        .hook(UUID, "Stop", json!({"last_assistant_message":"More."}))
        .await;
    let last = |e: &Value| e["event"] == "ended" && e["said"][0] == "p1";
    let events = world.machine.read(UUID, 0, last).await;
    assert_eq!(
        kinds(&events),
        [
            "opened", "said", "replied", "ended", "said", "replied", "ended"
        ],
        "typed words are not said twice"
    );
    assert_eq!(events[1]["at_ms"], 1_767_323_045_000_u64);

    // A command of the program's own, and one for the shell, which is only words here.
    assert_eq!(world.machine.say(UUID, "p2", "/context").await, 200);
    for said in [
        "<command-name>/context</command-name>",
        "<local-command-stdout>27k",
    ] {
        world.put(
            UUID,
            &json!({"type":"system","subtype":"local_command","content":said}),
        );
    }
    let last = |e: &Value| e["event"] == "ended" && e["said"][0] == "p2";
    world.machine.read(UUID, 7, last).await;
    assert_eq!(world.machine.say(UUID, "p3", "!ls").await, 200);
    assert_eq!(world.window.told.lock().unwrap()[1..], ["/context", " !ls"]);
    world.prompt(UUID, "u3", " !ls");
    world.hook(UUID, "Stop", json!({})).await;

    for (holds, why) in [
        (Input::Holds("half".into()), "writing"),
        (Input::Away, "asks something"),
    ] {
        *world.window.holds.lock().unwrap() = holds;
        let what = json!({"do":"say","content":[{"kind":"text","text":"now"}]});
        let (status, said) = world.machine.order(UUID, "p4", what).await;
        assert_eq!(status, 400);
        assert!(said.to_string().contains(why), "{said}");
    }
    let shown = world.shown(UUID, state("idle")).await;
    assert_eq!(shown["now"]["seq"], 11, "what is refused leaves nothing");

    // Closed there, it goes on from the deck.
    world.leave().await;
    let shown = world.shown(UUID, state("idle")).await;
    assert_eq!(shown["place"], "headless");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_is_given_on_the_deck_or_in_the_window_and_the_first_counts() {
    let mut world = World::new(Place::Terminal).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.prompt(UUID, "u1", "clean up");
    let request = |command: &str| json!({"tool_name":"Bash","tool_input":{"command":command}});

    world.reply(UUID, &call("c1", "rm a"), "tool_use");
    let (said, ()) = tokio::join!(
        world.hook(UUID, "PermissionRequest", request("rm a")),
        async {
            let shown = world.shown(UUID, state("waiting")).await;
            let ask = shown["now"]["asks"][0]["id"].clone();
            let what = json!({"do":"answer","ask":ask,"value":{"allow":0}});
            assert_eq!(world.machine.order(UUID, "o1", what).await.0, 200);
        }
    );
    let said: Value = serde_json::from_str(&said).unwrap();
    let decision = &said["hookSpecificOutput"]["decision"];
    assert_eq!(decision["behavior"], "allow");
    assert_eq!(decision["updatedInput"]["command"], "rm a");

    world.reply(UUID, &call("c2", "rm b"), "tool_use");
    let (said, ()) = tokio::join!(
        world.hook(UUID, "PermissionRequest", request("rm b")),
        async {
            world.shown(UUID, state("waiting")).await;
            let result = json!({"type":"tool_result","tool_use_id":"c2","content":"done"});
            world.put(
                UUID,
                &json!({"type":"user","uuid":"r2","message":{"content":[result]}}),
            );
            world.shown(UUID, state("working")).await;
        }
    );
    assert_eq!(said, "", "answered there, the hook has nothing to say");
    world.leave().await;
    let events = world.machine.read(UUID, 0, is("ended")).await;
    assert_eq!(events.last().unwrap()["how"], "stopped");
}

/// The question that the window shows.
fn asks(words: &str) -> Input {
    Input::Asks(Dialog {
        words: words.into(),
        is_yes: true,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_window_goes_on_asking_after_a_yes_is_answered_there_too() {
    let mut world = World::new(Place::Terminal).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.prompt(UUID, "u1", "hook it up");
    let hooks = "touch .git/hooks/x";
    let stands = |world: &World, words: &str| {
        *world.window.holds.lock().unwrap() = asks(words);
    };
    let give = async |world: &World, id: &str, value: Value| {
        let shown = world.shown(UUID, state("waiting")).await;
        let ask = &shown["now"]["asks"][0];
        let what = json!({"do":"answer","ask":ask["id"],"value":value});
        assert_eq!(world.machine.order(UUID, id, what).await.0, 200);
        ask.clone()
    };
    let pressed = |world: &World| world.window.pressed.lock().unwrap().clone();
    let request = json!({"tool_name":"Bash","tool_input":{"command":hooks}});

    // Refused, it is never said yes to there, however long it stands.
    world.reply(UUID, &call("c1", hooks), "tool_use");
    stands(&world, "touch .git/\nhooks/x\nDo you want to proceed?");
    tokio::join!(
        world.hook(UUID, "PermissionRequest", request.clone()),
        give(&world, "o1", json!({"deny":""}))
    );
    tokio::time::sleep(Duration::from_millis(4200)).await;
    assert_eq!(pressed(&world), b"");
    *world.window.holds.lock().unwrap() = Input::Free;
    world.shown(UUID, state("working")).await;

    // Allowed, it still stands there.
    world.reply(UUID, &call("c2", hooks), "tool_use");
    stands(&world, "touch .git/\nhooks/x\nDo you want to proceed?");
    tokio::join!(
        world.hook(UUID, "PermissionRequest", request),
        give(&world, "o2", json!({"allow":0}))
    );
    let by = std::time::Instant::now() + Duration::from_secs(10);
    while pressed(&world).is_empty() && std::time::Instant::now() < by {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(pressed(&world), b"\r");

    // One that no hook told of is asked here in the window's words, and answered there.
    for (id, value, key) in [
        ("o3", json!({"allow":0}), 13),
        ("o4", json!({"deny":""}), 27),
    ] {
        stands(&world, "Reach example.org\nDo you want to allow this?");
        let ask = give(&world, id, value).await;
        assert_eq!(ask["title"], "Do you want to allow this?");
        assert!(ask["why"].to_string().contains("Reach example.org"));
        world.shown(UUID, state("working")).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(pressed(&world).last(), Some(&key));
    }
    // Answered there, it is no question here any more.
    stands(&world, "Reach example.org\nDo you want to allow this?");
    world.shown(UUID, state("waiting")).await;
    *world.window.holds.lock().unwrap() = Input::Free;
    world.shown(UUID, state("working")).await;
    assert_eq!(pressed(&world).len(), 3);
    world.leave().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_reaches_the_window_and_a_prompt_taken_back_ends_its_turn() {
    let mut world = World::new(Place::Terminal).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.prompt(UUID, "u1", "tell a story");
    world.shown(UUID, state("working")).await;
    *world.window.holds.lock().unwrap() = Input::Holds("tell a\nstory".into());
    let (status, _) = world.machine.order(UUID, "o1", json!({"do":"stop"})).await;
    assert_eq!(status, 200);
    world.shown(UUID, state("idle")).await;
    let pressed = world.window.pressed.lock().unwrap().clone();
    assert_eq!(
        pressed, b"\x1b\x1b\x1b",
        "one to stop, two to clear the box"
    );

    *world.window.holds.lock().unwrap() = Input::Free;
    world.prompt(UUID, "u2", "again");
    world.reply(UUID, &call("c1", "ls"), "tool_use");
    world.shown(UUID, state("working")).await;
    world.prompt(UUID, "u3", "[Request interrupted by user]");
    world.shown(UUID, state("idle")).await;

    // A hook of the person's sends it back to work after the turn.
    world.reply(UUID, &call("c2", "git push"), "tool_use");
    world.shown(UUID, state("working")).await;
    world.hook(UUID, "Stop", json!({})).await;
    world.shown(UUID, state("idle")).await;
    world.leave().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_seat_goes_with_the_person_and_an_old_talk_is_there_whole() {
    let old = "99999999-2222-4333-8444-555555555555";
    let mut world = World::new(Place::Terminal).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.shown(UUID, state("idle")).await;
    world.prompt(old, "u1", "first");
    world.reply(old, &text("One."), "end_turn");
    world.prompt(old, "u2", "<command-name>/effort</command-name>");
    world.prompt(old, "u3", "second");
    world.reply(old, &text("Two."), "end_turn");
    world
        .hook(UUID, "SessionEnd", json!({"reason":"resume"}))
        .await;
    world.hook(old, "SessionStart", json!({})).await;
    world.shown(old, state("idle")).await;
    let (status, _) = world
        .machine
        .call("GET", &format!("sessions/{UUID}"), TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 404, "nothing was said in it");
    let events = world
        .machine
        .read(old, 0, |e| e["event"] == "ended" && e["said"][0] == "u3")
        .await;
    assert_eq!(
        kinds(&events),
        [
            "opened", "said", "replied", "ended", "said", "replied", "ended"
        ]
    );
    assert_eq!(events[3]["how"], "done");
    world.leave().await;

    // Opened again, it goes on where the log is.
    let home = Home::at(world.machine.dir.path().join("cdeck"));
    world.launch(&home);
    world.hook(old, "SessionStart", json!({})).await;
    world.shown(old, |shown| shown["place"] == "terminal").await;
    world.prompt(old, "u4", "third");
    let shown = world.shown(old, state("working")).await;
    assert_eq!(shown["now"]["seq"], 8);
    world.leave().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_is_told_in_its_own_protocol() {
    let mut world = World::new(Place::Editor).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.shown(UUID, state("idle")).await;
    assert_eq!(world.machine.say(UUID, "p1", "hello").await, 200);
    let told = world.window.told.lock().unwrap().clone();
    let line: Value = serde_json::from_str(&told[0]).unwrap();
    assert_eq!(line["message"]["content"][0]["text"], "hello");
    world.prompt(UUID, line["uuid"].as_str().unwrap(), "hello");
    world.reply(UUID, &text("Hi."), "end_turn");
    let (status, _) = world.machine.order(UUID, "o1", json!({"do":"stop"})).await;
    assert_eq!(status, 200);
    let told = world.window.told.lock().unwrap().clone();
    assert!(told[1].contains("interrupt"), "{told:?}");
    world.hook(UUID, "Stop", json!({})).await;
    let events = world.machine.read(UUID, 0, is("ended")).await;
    assert_eq!(kinds(&events), ["opened", "said", "replied", "ended"]);
    world.prompt(UUID, "u2", "from the editor itself");
    let theirs = |e: &Value| e["by"]["at"] == "editor";
    world.machine.read(UUID, 4, theirs).await;
    world.leave().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_broke_off_is_shown_as_that_and_nobody_goes_on_for_the_person() {
    let machine = Machine::new().await;
    let home = Home::at(machine.dir.path().join("cdeck"));
    let mut opened = log::testkit::opened(UUID);
    opened.cwd = machine.work();
    let mut log = Writer::open(&home, opened).unwrap();
    log.append(Body::Said {
        id: "u1".into(),
        by: Author::Harness,
        content: vec![Block::text("go")],
    })
    .unwrap();
    let place = log.dir().join("place");
    drop(log);
    std::fs::write(place, "\"terminal\"").unwrap();
    tokio::spawn(Arc::clone(&machine.sessions).resume());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let path = format!("sessions/{UUID}");
    let (_, shown) = machine.call("GET", &path, TOKEN, &Value::Null).await;
    assert_eq!(shown["now"]["state"], "failed", "{shown}");
    assert_eq!(shown["now"]["seq"], 2);
    // Until somebody says something, wherever that is.
    assert_eq!(machine.say(UUID, "p1", "go on").await, 200);
    machine.read(UUID, 0, is("ended")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_project_taught_is_handed_over_as_it_starts_and_when_its_subject_comes_up() {
    let world = World::new(Place::Terminal).await;
    let work = world.machine.work();
    std::fs::create_dir_all(work.join(".git")).unwrap();
    std::fs::create_dir_all(work.join(".cdeck/rules")).unwrap();
    std::fs::create_dir_all(work.join(".cdeck/memory")).unwrap();
    let write = |at: &str, text: &str| std::fs::write(work.join(".cdeck").join(at), text).unwrap();
    write(
        "rules/build.md",
        "---\ndescription: Build first.\n---\nWith `make`.",
    );
    write(
        "rules/store.md",
        "---\ndescription: Start the emulator.\nwhen: store/**\n---\n",
    );
    write(
        "memory/retries.md",
        "---\ndescription: Hooks retry.\n---\nx",
    );
    let begins = async || world.hook(UUID, "SessionStart", json!({})).await;
    assert_eq!(begins().await, "", "nobody has agreed to the project yet");
    let agreed = json!({"projects": {work.to_string_lossy(): {"hasTrustDialogAccepted": true}}});
    // In the profile that the session runs on, and not in the default one.
    let logins = world
        .record(UUID)
        .ancestors()
        .nth(3)
        .unwrap()
        .join(".claude.json");
    assert_ne!(logins, world.machine.dir.path().join(".claude.json"));
    std::fs::write(logins, agreed.to_string()).unwrap();
    let first = begins().await;
    for words in [
        "Build first. With `make`.",
        ".cdeck/memory/retries.md: Hooks retry.",
        "\"hookEventName\":\"SessionStart\"",
    ] {
        assert!(first.contains(words), "{words}: {first}");
    }
    assert!(!first.contains("emulator"), "{first}");

    let edits = async |file: &str, agent: &str| {
        let input = json!({"file_path": work.join(file), "old_string": "a", "new_string": "b"});
        let more = json!({"tool_name": "Edit", "tool_input": input, "agent_id": agent});
        world.hook(UUID, "PreToolUse", more).await
    };
    assert_eq!(edits("src/a.rs", "").await, "");
    let told = edits("store/a.rs", "").await;
    assert!(told.contains("Start the emulator."), "{told}");
    assert_eq!(edits("store/b.rs", "").await, "", "once");
    assert_ne!(
        edits("store/b.rs", "c1").await,
        "",
        "another agent's window"
    );
    begins().await;
    assert_ne!(edits("store/b.rs", "").await, "", "a new window");

    // The house counts it where something was said.
    world.prompt(UUID, "u1", "hello");
    let events = world
        .machine
        .read(UUID, 0, |e| e["key"] == "area..cdeck/rules/store.md")
        .await;
    assert!(events.iter().any(|e| e["key"] == "taught"), "{events:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_does_not_wait_for_what_the_seat_is_reading() {
    let world = World::new(Place::Editor).await;
    world.hook(UUID, "SessionStart", json!({})).await;
    world.prompt(UUID, "u1", "hello");
    world.shown(UUID, state("working")).await;
    // The seat looks two seconds for these words, which the record never gets.
    let ends = json!({"last_assistant_message": "not there"});
    let begun = std::time::Instant::now();
    world.hook(UUID, "Stop", ends).await;
    let input = json!({"command": "ls"});
    let runs = json!({"tool_name": "Bash", "tool_input": input});
    world.hook(UUID, "PreToolUse", runs).await;
    assert!(begun.elapsed() < Duration::from_secs(1), "{begun:?}");
    // And it did read on: the turn ends when it has looked.
    let ended = world.shown(UUID, |shown| shown["now"]["state"] != "working");
    ended.await;
    assert!(begun.elapsed() > Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_agent_in_a_window_says_to_its_owner_stands_in_the_inbox_and_leave_is_not_its_to_give()
 {
    let mut world = World::new(Place::Terminal).await;
    let calls = |world: &World, input: Value| {
        let at = world.at.clone();
        let call = Call {
            fleet: "tell".to_owned(),
            input,
        };
        crate::model::pool::begin(move || call.passed_on(Some(&at)))
    };
    let hello = json!({ "to": "owner", "text": "The build is through." });
    let early = calls(&world, hello.clone()).await.unwrap();
    assert_eq!(early, Err(GONE.to_owned()), "it has no session yet");
    world.hook(UUID, "SessionStart", json!({})).await;
    world
        .shown(UUID, |shown| shown["place"] == "terminal")
        .await;
    let said = calls(&world, hello.clone()).await.unwrap();
    assert!(
        said.as_ref().is_ok_and(|said| said.contains("inbox")),
        "{said:?}"
    );
    let events = world.machine.read(UUID, 0, is("rang")).await;
    assert_eq!(events.last().unwrap()["text"], "The build is through.");
    let allow = json!({ "to": "den/t1", "question": "q", "allow": "Run: ./build" });
    let said = calls(&world, allow).await.unwrap();
    assert!(said.unwrap_err().starts_with("Only the user"));
    world.leave().await;
    assert_eq!(calls(&world, hello).await.unwrap(), Err(GONE.to_owned()));
}
