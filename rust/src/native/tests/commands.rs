//! What a person calls up as `/name`, with the whole harness at work.

use super::task::start;
use super::*;
use crate::session::block::say_all;
use crate::session::reading::TITLE;

impl Rig {
    /// The answer to a command, once it is there.
    pub async fn call(&mut self, text: &str) -> String {
        self.tell(text);
        let id = ItemId(format!("o{}", self.orders));
        self.until(|rig| rig.shown(&id).is_some()).await;
        self.shown(&id).unwrap()
    }

    fn shown(&self, item: &ItemId) -> Option<String> {
        self.bodies().into_iter().find_map(|body| match body {
            Body::Shown { id, blocks, .. } if id == *item => Some(say_all(&blocks)),
            _ => None,
        })
    }

    /// What cdeck showed by itself about something that was called up earlier.
    pub fn last_shown(&self) -> String {
        let shown = self.bodies().into_iter().rev().find_map(|body| match body {
            Body::Shown { blocks, .. } => Some(say_all(&blocks)),
            _ => None,
        });
        shown.unwrap()
    }
}

fn touch(file: &str) -> Says {
    Says::Call("shell", json!({ "run": format!("echo a > {file}") }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_is_answered_without_a_model_which_never_hears_of_it() {
    let mut rig = Rig::new(vec![Says::Words("hello")]);
    assert!(rig.call("/context").await.contains("Nothing has been said"));
    rig.say("hi").await;
    for (command, holds) in [
        ("/help", "/goal <what"),
        ("/commands", "/goal <what"),
        ("/status", "native"),
        ("/context", "in all"),
        ("/agents", "no children"),
        ("/tasks", "Nothing runs"),
        ("/diff", "changed no file"),
        ("/hooks", "No hook runs here"),
        ("/permissions", "commands may write in"),
        ("/memory", "/remember"),
        ("/mcp", "No MCP server"),
        ("/house", "nothing here"),
        ("/rewind", "earlier prompts"),
        ("/clear", "new session"),
        ("/goal", "No goal is set"),
        ("/btw", "Say the question"),
        ("/frobnicate now", "nothing called /frobnicate"),
    ] {
        let said = rig.call(command).await;
        assert!(said.contains(holds), "{command}: {said}");
    }
    assert_eq!(rig.requests().len(), 1);
    rig.say("go on").await;
    let words = rig.last_words();
    assert!(
        !words.contains("frobnicate") && !words.contains("No hook runs"),
        "{words}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_only_begins_like_a_command_goes_to_the_model_and_a_command_of_ones_own_wins() {
    let own = json!("Look at the pictures.");
    let mut rig = Rig::with(&[("claude/commands/diff.md", &own)], vec![]);
    rig.say("/tmp is full, why?").await;
    assert!(rig.last_words().contains("/tmp is full"));
    rig.say("/diff").await;
    assert!(rig.last_words().contains("Look at the pictures."));
    rig.say("/loop 5m look at the queue").await;
    let words = rig.last_words();
    assert!(
        words.contains("do it once now") && words.contains("5m look at the queue"),
        "{words}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_and_a_name_are_given_in_words() {
    let mut rig = Rig::new(vec![]);
    assert_eq!(rig.call("/model t2").await, "tier is T2 now.");
    let shown = rig.call("/model").await;
    assert!(
        shown.contains("T2 (now)") && shown.contains("T4"),
        "{shown}"
    );
    assert!(rig.call("/effort sideways").await.starts_with("Not set:"));
    rig.call("/rename The big export").await;
    rig.say("go").await;
    assert_eq!(rig.journal.now().title, "The big export");
    assert!(rig.requests()[0].contains(r#""model":"T2""#));
    let is_wrong =
        |body: &Body| matches!(body, Body::Set { values } if values.contains_key("effort"));
    assert!(!rig.bodies().iter().any(is_wrong));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_changed_is_shown_as_it_stands_and_the_conversation_can_be_folded() {
    let edit = |change: Value| Says::Call("edit", json!({ "changes": [change] }));
    let mut rig = Rig::new(vec![
        edit(json!({ "path": "a.txt", "create": "one\ntwo\n" })),
        edit(json!({ "path": "b.txt", "create": "gone again" })),
        edit(json!({ "path": "b.txt", "delete": true })),
        Says::Words("written"),
        Says::Words("the summary"),
    ]);
    rig.say("write it").await;
    rig.quiet(4).await;
    let diff = rig.call("/diff").await;
    assert!(diff.contains("a.txt") && diff.contains("+2"), "{diff}");
    assert!(!diff.contains("b.txt"), "{diff}");
    rig.call("/compact").await;
    rig.until(|rig| {
        rig.bodies()
            .iter()
            .any(|b| matches!(b, Body::Folded { .. }))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_on_the_side_waits_for_nothing_and_leaves_no_trace() {
    let slow = json!({ "run": "echo begun; sleep 2" });
    let mut rig = Rig::new(vec![
        Says::Call("shell", slow),
        Says::Words("It is blue."),
        Says::Words("done"),
        Says::Words("again"),
    ]);
    rig.tell("go");
    rig.until(|rig| {
        let bodies = rig.bodies();
        bodies.iter().any(|b| matches!(b, Body::Replied { .. }))
    })
    .await;
    // Asked while the command runs, whose call has no result yet.
    assert_eq!(rig.call("/btw which colour?").await, "It is blue.");
    assert!(!rig.bodies().iter().any(|b| matches!(b, Body::Ran { .. })));
    let aside = rig.last_words();
    // The call itself would be refused without its result; what runs is told in words.
    assert!(
        aside.contains("which colour?") && !aside.contains("tool_use"),
        "{aside}"
    );
    rig.quiet(3).await;
    assert_eq!(rig.end(), TurnEnd::Done);
    rig.say("more").await;
    let words = rig.last_words();
    assert!(
        !words.contains("colour") && !words.contains("blue"),
        "{words}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_of_ones_own_is_shown_and_the_model_hears_of_it_once() {
    let mut rig = Rig::new(vec![
        Says::Words("Two files."),
        Says::Words("Yes."),
        Says::Words("It stands well."),
        Says::Words("The summary."),
    ]);
    let run = |command: &str| What::Run {
        command: command.to_owned(),
    };
    rig.ordered(run("echo one; echo two; exit 3"))
        .await
        .unwrap();
    rig.quiet(1).await;
    assert!(
        rig.last_shown().contains("one\ntwo\n"),
        "{}",
        rig.last_shown()
    );
    let words = rig.last_words();
    assert!(
        words.contains("one\\ntwo") && words.contains("exit 3"),
        "{words}"
    );
    rig.say("sure?").await;
    let told = |rig: &Rig| {
        let bodies = rig.bodies().into_iter();
        bodies
            .filter(|b| matches!(b, Body::Told { key, .. } if key.starts_with("ran.")))
            .count()
    };
    assert_eq!(told(&rig), 1);
    assert_eq!(rig.call("/recap").await, "It stands well.");
    assert!(rig.last_words().contains("Where does this session stand?"));
    rig.call("/compact keep the exit code").await;
    rig.quiet(4).await;
    assert!(rig.last_words().contains("keep the exit code"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_command_that_it_asked_for_wakes_the_model_once() {
    // Also where it is to say nothing of the person's own commands.
    let settings = json!({ "respondToBashCommands": false });
    let files = [("claude/settings.json", &settings)];
    let mut rig = Rig::with(&files, vec![Says::Words("Good."), Says::Words("Yes.")]);
    let secret = "a1b2".repeat(10);
    let ran = What::Ran {
        command: "sudo install x".to_owned(),
        exit: 4,
        printed: format!("\u{1b}[32mhalf of it\u{1b}[0m\r\nBearer {secret}\r\n"),
    };
    let order = Order {
        id: OrderId("t1.ended".into()),
        by: Author::Owner {
            at: "a phone".into(),
        },
        what: ran,
    };
    for _ in 0..2 {
        let running = rig.running.as_mut().unwrap();
        assert_eq!(running.command(&order).await, Some(Ok(())));
    }
    rig.quiet(1).await;
    let words = rig.last_words();
    for told in ["sudo install x", "half of it\\nBearer", "exit 4"] {
        assert!(words.contains(told), "{told}: {words}");
    }
    assert!(!words.contains(&secret) && !words.contains("[32m"));
    let events = format!("{:?}", rig.bodies());
    assert!(!events.contains(&secret));
    rig.say("and?").await;
    assert_eq!(rig.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_comes_while_a_request_is_made_ready_goes_along_whole() {
    // The hook that hears the first prompt goes on until the rest has come.
    let waits = "test -e begun || { touch begun; until test -e come; do sleep 0.02; done; }";
    let hook = json!([{ "hooks": [{ "type": "command", "command": waits }] }]);
    let settings = json!({ "hooks": { "UserPromptSubmit": hook } });
    let files = [("claude/settings.json", &settings)];
    let mut rig = Rig::with(&files, vec![Says::Words("Good.")]);
    std::fs::write(rig.work.join("note.txt"), "the tide is high").unwrap();
    let says = |text: &str| What::Say {
        content: vec![Block::text(text)],
    };
    rig.order(says("go")).unwrap();
    rig.until(|rig| rig.work.join("begun").exists()).await;
    let command = "echo by-hand $((40 + 2))".to_owned();
    rig.ordered(What::Run { command }).await.unwrap();
    let is_shown = |b: &Body| matches!(b, Body::Shown { .. });
    rig.until(|rig| rig.bodies().iter().any(is_shown)).await;
    rig.order(says("read @note.txt")).unwrap();
    std::fs::write(rig.work.join("come"), "").unwrap();
    rig.quiet(1).await;
    let first = &rig.requests()[0];
    assert!(first.contains("by-hand 42"), "{first}");
    assert!(first.contains("the tide is high"), "{first}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_of_ones_own_can_wait_for_the_next_prompt() {
    let settings = json!({ "respondToBashCommands": false });
    let files = [("claude/settings.json", &settings)];
    let mut rig = Rig::with(&files, vec![Says::Words("ok")]);
    let command = "echo three".to_owned();
    rig.ordered(What::Run { command }).await.unwrap();
    let is_shown = |b: &Body| matches!(b, Body::Shown { .. });
    rig.until(|rig| rig.bodies().iter().any(is_shown)).await;
    rig.say("and?").await;
    assert_eq!(rig.requests().len(), 1);
    assert!(rig.last_words().contains("three"), "{}", rig.last_words());
}

fn copy_of(rig: &Rig) -> Journal {
    let mut all = std::fs::read_dir(rig.home.sessions()).unwrap();
    let copy = all.find_map(|dir| {
        let name = dir.unwrap().file_name().into_string().unwrap();
        (name != "s" && name != "p").then(|| SessionId::from(name.as_str()))
    });
    Journal::resume(&rig.home, &copy.unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_goes_on_without_what_works_for_the_original() {
    let wake = json!({ "seconds": 600, "prompt": "look at the key" });
    let mut rig = Rig::new(vec![
        Says::Call("later", wake),
        Says::Words("The key is 7."),
        start(&["src"], &json!({})),
        Says::Words("It is on its way."),
    ]);
    assert!(rig.call("/fork").await.contains("nothing to copy"));
    rig.say("the key?").await;
    rig.tell("make it fast");
    let child = rig.waiting(4).await;
    let before = rig.bodies().len();
    let said = rig.call("/fork The other way").await;
    assert!(said.contains("Copied as \"The other way\""), "{said}");
    // One line for its answer; the child still works for it.
    assert_eq!(rig.bodies().len(), before + 1);
    assert_eq!(rig.journal.children_at_work(), [child]);
    assert_eq!(
        (rig.journal.laters().len(), copy_of(&rig).laters().len()),
        (1, 0)
    );
    let copy = copy_of(&rig);
    assert_eq!(copy.now().title, "The other way");
    assert_eq!(
        (copy.children_at_work(), copy.unanswered()),
        (vec![], vec![])
    );
    let events = copy.events().unwrap();
    let mut window = window::Window::new(copy.piles().clone());
    for event in crate::session::reading::live(&events) {
        window.take(event).unwrap();
    }
    let words = window.request("m", 9);
    assert!(words.contains("The key is 7.") && words.contains("a session of its own"));
    assert!(
        !words.contains("make it fast"),
        "that prompt is still open: {words}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_is_written_to_a_file_and_never_over_one() {
    let mut rig = Rig::new(vec![touch("a.txt"), Says::Words("It is written.")]);
    rig.say("write it").await;
    rig.quiet(2).await;
    let own = rig.call("/export").await;
    let path = own.strip_prefix("Written to ").unwrap();
    let path = path.split_once(" on ").unwrap().0;
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{e}: {own}"));
    for holds in ["## You\n\nwrite it", "- `shell` ", "It is written."] {
        assert!(text.contains(holds), "{holds}: {text}");
    }
    let named = rig.call("/export talk.md").await;
    assert!(rig.work.join("talk.md").is_file(), "{named}");
    let again = rig.call("/export talk.md").await;
    assert!(again.contains("is there already"), "{again}");
    let outside = rig.call("/export /etc/cdeck-talk.md").await;
    assert!(outside.contains("outside what this session"), "{outside}");
}

#[tokio::test(flavor = "multi_thread")]
async fn work_goes_on_until_the_command_of_a_goal_succeeds() {
    let mut rig = Rig::new(vec![
        Says::Words("I am done."),
        touch("ok.txt"),
        Says::Words("Now it is there."),
        Says::Words("hello"),
    ]);
    rig.say("/goal check test -f ok.txt").await;
    rig.quiet(3).await;
    let requests = rig.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].contains("work goes on until `test -f ok.txt`"));
    assert!(requests[1].contains("`test -f ok.txt` does not succeed"));
    assert_eq!(rig.last_shown(), "The goal is reached.");
    // It is over: nothing is looked at after the next turn.
    rig.say("hi").await;
    assert_eq!((rig.requests().len(), rig.end()), (4, TurnEnd::Done));
    assert!(rig.call("/goal").await.contains("No goal is set"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_goal_that_nothing_is_tried_for_does_not_go_round_for_ever() {
    let mut rig = Rig::new(vec![Says::Words("I am done."), Says::Words("I am.")]);
    rig.say("/goal check false").await;
    rig.quiet(2).await;
    assert_eq!(rig.requests().len(), 2);
    assert!(rig.last_shown().contains("Nothing more was tried"));
    assert!(rig.call("/goal").await.contains("until `false` succeeds"));
    assert!(rig.call("/goal clear").await.starts_with("Ended:"));
    rig.say("hi").await;
    assert_eq!(rig.requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_goal_in_words_is_judged_by_what_was_run() {
    let judged = |met: bool| {
        let input = json!({ "met": met, "missing": "no run of the tests." });
        Says::Call("record_goal", input)
    };
    let mut rig = Rig::new(vec![
        Says::Words("All tests pass."),
        judged(false),
        touch("ran.txt"),
        Says::Words("They ran."),
        judged(true),
    ]);
    rig.say("/goal the tests pass").await;
    rig.quiet(5).await;
    let requests = rig.requests();
    assert_eq!(requests.len(), 5);
    assert!(requests[1].contains("The goal:") && !requests[1].contains("All tests pass."));
    assert!(requests[2].contains("no run of the tests."));
    assert_eq!(rig.last_shown(), "The goal is reached.");
    let is_title = |body: &Body| matches!(body, Body::Set { values } if values.contains_key(TITLE));
    assert!(!rig.bodies().iter().any(is_title));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_goes_on_in_another_folder_as_a_session_of_its_own() {
    let mut rig = Rig::new(vec![Says::Words("The key is 7.")]);
    let other = rig.work.join("other");
    std::fs::create_dir_all(&other).unwrap();
    rig.say("the key?").await;
    assert!(rig.call("/cd").await.contains("This session works in"));
    let said = rig.call("/cd other").await;
    assert!(said.contains("The conversation goes on in"), "{said}");
    let copy = copy_of(&rig);
    assert_eq!(copy.opened().cwd, other);
    assert_ne!(rig.journal.opened().cwd, other);
    let events = copy.events().unwrap();
    let told = events.iter().any(
        |event| matches!(&event.body, Body::Told { text, .. } if text.contains("from here on")),
    );
    assert!(told);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_said_during_a_long_call_is_answered_beside_it_and_the_work_learns_of_that() {
    let slow = json!({ "run": "echo 4 of 9; sleep 3" });
    let mut rig = Rig::new(vec![
        Says::Call("shell", slow),
        Says::Words("It is at 4 of 9; the colour comes after it."),
        Says::Words("It is blue."),
    ]);
    rig.tell("go");
    rig.until(|rig| !rig.journal.running().is_empty()).await;
    rig.tell("How far is it? And make it blue.");
    let beside = |rig: &Rig| {
        let word = rig.bodies().into_iter().find_map(|body| match body {
            Body::Rang(word) => Some(word),
            _ => None,
        });
        word.map(|word| word.text)
    };
    rig.until(|rig| beside(rig).is_some()).await;
    assert!(!rig.journal.running().is_empty(), "the call still runs");
    let asked = rig.last_words();
    for part in [
        "`echo 4 of 9; sleep 3`, for ",
        "has printed:\\n4 of 9",
        "And make it blue.",
    ] {
        assert!(asked.contains(part), "{part}: {asked}");
    }
    rig.quiet(3).await;
    let words = rig.last_words();
    assert!(
        words.contains("And make it blue.") && words.contains("answered beside the work"),
        "{words}"
    );
}
