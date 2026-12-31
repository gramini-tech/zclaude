//! What a session's lead has done in it without its model, and the lead's side of that.

use super::task::{brief, start};
use super::*;

fn lead() -> Author {
    Author::Session {
        session: "p".into(),
    }
}

fn run(command: &str) -> What {
    What::Run {
        command: command.into(),
    }
}

fn say(text: &str) -> What {
    What::Say {
        content: vec![Block::text(text)],
    }
}

impl Rig {
    /// What the lead's last command came to.
    async fn came(&self) -> String {
        let id = format!("led.o{}", self.orders);
        let find = |rig: &Self| {
            rig.bodies().into_iter().find_map(|body| match body {
                Body::Shown { id: of, blocks, .. } if of.0 == id => {
                    Some(crate::session::block::say_all(&blocks))
                }
                _ => None,
            })
        };
        self.until(|rig| find(rig).is_some()).await;
        find(self).unwrap()
    }

    fn windows(&self) -> usize {
        let bodies = self.bodies().into_iter();
        bodies.filter(|b| matches!(b, Body::Window { .. })).count()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_lead_commands_is_done_without_a_request() {
    let script = ["read", "more read", "it goes on"].map(Says::Words);
    let mut rig = Rig::born(&[], script.into(), Some(&brief(&["src"], None)));
    for words in ["look at it", "look once more"] {
        rig.ordered_by(lead(), say(words)).await.unwrap();
        rig.until(|rig| rig.journal.unanswered().is_empty()).await;
    }
    assert_eq!(rig.requests().len(), 2);
    let done = [
        ("echo it is $((20 + 3))", "it is 23"),
        ("/status", "native"),
        ("/btw how far are you?", "`tell` it"),
        ("/mode bypass", "`set` does that"),
        (" ", "There is no command"),
    ];
    for (command, shows) in done {
        rig.ordered_by(lead(), run(command)).await.unwrap();
        let shown = rig.came().await;
        assert!(shown.contains(shows), "{command}: {shown}");
    }
    // To before the last words, which the lead need not name.
    let back = What::Rewind { to: 0 };
    rig.ordered_by(lead(), back).await.unwrap();
    let to = rig.seq_of("look once more");
    let is_back = |b: &Body| matches!(b, Body::Rewound { to: at, .. } if *at == to);
    assert!(rig.bodies().iter().any(is_back));

    rig.ordered_by(lead(), run("echo after it")).await.unwrap();
    rig.came().await;
    let keep = "Half of it is read.".to_owned();
    let fold = What::Compact { keep };
    let windows = rig.windows();
    rig.ordered_by(lead(), fold).await.unwrap();
    rig.until(|rig| rig.windows() > windows).await;
    rig.quiet(0).await;
    assert_eq!(rig.requests().len(), 2, "code did all of it");

    rig.ordered_by(lead(), say("go on")).await.unwrap();
    rig.until(|rig| rig.requests().len() == 3).await;
    let words = rig.last_words();
    for has in [
        "What it says of the work until then:",
        "Half of it is read.",
        "The session that started you ran this here: `echo after it`",
    ] {
        assert!(words.contains(has), "{has}: {words}");
    }
    assert!(!words.contains("look once more"), "{words}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leads_command_passes_the_gate_and_is_run_once() {
    let refuse = "grep -q forbidden && { echo not here >&2; exit 2; }; exit 0";
    let settings = json!({ "hooks": { "PreToolUse": hook(refuse) } });
    let files = [("claude/settings.json", &settings)];
    let mut rig = Rig::born(&files, vec![], Some(&brief(&["src"], None)));
    rig.ordered_by(lead(), say("wait")).await.unwrap();
    rig.until(|rig| rig.journal.unanswered().is_empty()).await;
    rig.ordered_by(lead(), run("touch forbidden"))
        .await
        .unwrap();
    let shown = rig.came().await;
    assert!(
        shown.contains("Not run:") && shown.contains("not here"),
        "{shown}"
    );
    assert!(!rig.work.join("forbidden").exists());

    let order = Order {
        id: "twice".into(),
        by: lead(),
        what: run("echo x >> times"),
    };
    let running = rig.running.as_mut().unwrap();
    for _ in 0..2 {
        assert_eq!(running.command(&order).await, Some(Ok(())));
    }
    rig.quiet(0).await;
    let running = rig.running.as_mut().unwrap();
    assert_eq!(running.command(&order).await, Some(Ok(())));
    rig.quiet(0).await;
    let times = std::fs::read_to_string(rig.work.join("times")).unwrap();
    assert_eq!(times, "x\n");
    assert_eq!(rig.requests().len(), 1);
}

fn command(what: &Value) -> Says {
    let mut command = json!({ "id": "a" });
    for (key, value) in what.as_object().unwrap() {
        command[key] = value.clone();
    }
    Says::Call("task", json!({ "command": command }))
}

#[tokio::test(flavor = "multi_thread")]
async fn what_comes_of_a_command_is_the_answer_or_a_fact_later() {
    let mut rig = Rig::new(vec![
        start(&["src"], &json!({})),
        command(&json!({ "do": "run", "command": "./count" })),
        command(&json!({ "do": "run", "command": "./build" })),
        command(&json!({ "do": "set", "values": { "mode": "bypass" } })),
        command(&json!({ "do": "set", "values": { "effort": "low" } })),
        Says::Words("I wait."),
        Says::Words("Seen."),
    ]);
    let comes = [(0, "3 files"), (900, "all of it is built")];
    let comes = comes.map(|(ms, text)| (Duration::from_millis(ms), text));
    rig.line.comes.lock().unwrap().extend(comes);
    rig.tell("go");
    let child = rig.waiting(6).await;
    let results = rig.results();
    assert_eq!(results[1], "`./count` at a:\n3 files");
    assert!(results[2].starts_with("`./build` at a: not done yet"));
    assert!(results[3].contains("does not get bypass"), "{}", results[3]);
    assert_eq!(results[4], "set effort low at a: done.");
    let sent = json!({ "do": "run", "command": "./count" });
    assert_eq!(rig.posted()[2], (format!("/{child}"), sent));
    let is_told = |body: &Body| matches!(body, Body::Told { quoted: Some(q), .. } if q.contains("all of it is built"));
    rig.until(|rig| rig.bodies().iter().any(is_told)).await;
    rig.tell("and?");
    rig.until(|rig| rig.requests().len() == 7).await;
    let words = rig.last_words();
    assert!(words.contains("`./build` at a:"), "{words}");
    assert!(words.contains("all of it is built"), "{words}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_whose_end_the_session_did_not_see_is_said_to_be_open() {
    let mut rig = Rig::new(vec![]);
    let said = json!({ "said": "`./build` at a" });
    let open = facts::tell("command.o1", said, String::new(), None);
    rig.restart_after(vec![open]);
    rig.restart_after(vec![]);
    let bodies = rig.bodies();
    let closed = bodies.iter().filter(|body| {
        matches!(body, Body::Told { key, text, .. }
            if key == "command.o1" && text.contains("`./build` at a: this session ended"))
    });
    assert_eq!(closed.count(), 1);
}
