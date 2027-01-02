//! Calls through the whole gate, with the tools themselves.

use std::sync::atomic::AtomicUsize;

use super::*;
use crate::harness::Models;
use crate::model::testkit::{Answer as Reply, http_server};
use crate::native::boot::testkit::{Scratch, scratch};
use crate::native::model::Model;
use crate::native::tools::{self, testkit};
use crate::session::ask::run::{self, Hands};
use crate::session::ask::{Ask, Want, allow, deny};
use crate::session::block::say_all;
use crate::session::event::{Author, Body, RunEnd};
use crate::session::ids::OrderId;
use crate::session::order::{Order, What};

struct Rig {
    at: Scratch,
    _dir: tempfile::TempDir,
    cx: Cx,
    asked: Arc<AtomicUsize>,
}

impl Rig {
    /// A session with these settings of the person's; the scratch folder, being a temporary one,
    /// is closed but for the project.
    fn new(settings: &Value, mode: Mode, asker: Option<Asker>) -> Self {
        let at = scratch("");
        at.config("settings.json", &settings.to_string());
        let (dir, mut cx) = testkit::cx();
        cx.cwd.clone_from(&at.places.cwd);
        let env = Env::from_pairs([]);
        let boot = Boot::read(at.places.clone(), &env).unwrap();
        let home = Home::at(at.places.config.parent().unwrap().join("deck"));
        let shell_env: Arc<ShellEnv> = Arc::default();
        shell_env.set(std::env::vars_os().collect()).unwrap();
        let gate = Gate::new(
            Parts {
                home,
                env,
                program: testkit::program(dir.path()),
                headless: false,
                contained: false,
                who: "s".into(),
                shell_env,
                asker,
                events: &[],
                role: None,
            },
            &boot,
        );
        gate.set_mode(mode);
        let mut laws = Arc::try_unwrap(gate.laws.into_inner().unwrap())
            .ok()
            .unwrap();
        laws.fence.only_named();
        laws.skips_product = true;
        cx.gate = Arc::new(Gate {
            laws: RwLock::new(Arc::new(laws)),
            ..gate
        });
        cx.cleared = Cleared::None;
        Self {
            at,
            _dir: dir,
            cx,
            asked: Arc::default(),
        }
    }

    async fn call(&self, name: &str, input: Value) -> Done {
        let tool = tools::find(name).unwrap();
        self.cx.gate.perform(tool, None, &input, &self.cx).await
    }

    /// Answer each ask that comes.
    fn answer(&self, value: Value) {
        self.answers(move |_| value.clone());
    }

    fn answers(&self, answer: impl Fn(&Ask) -> Value + Send + 'static) {
        let (journal, asked) = (Arc::clone(&self.cx.journal), Arc::clone(&self.asked));
        tokio::spawn(async move {
            loop {
                for ask in journal.now().asks {
                    let n = asked.fetch_add(1, Ordering::SeqCst);
                    let order = Order {
                        id: OrderId(format!("a{n}")),
                        by: Author::Owner { at: "test".into() },
                        what: What::Answer {
                            ask: ask.id.clone(),
                            value: answer(&ask),
                        },
                    };
                    journal.take(&order).unwrap();
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        });
    }

    fn asks(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn has(&self, name: &str) -> bool {
        self.at.places.root.join(name).exists()
    }
}

fn why(done: &Done) -> &str {
    match &done.how {
        RunEnd::Denied(why) => why,
        other => panic!("{other:?}"),
    }
}

/// The commands that the person was asked to run.
fn handed(rig: &Rig) -> Vec<run::Command> {
    testkit::logged(&rig.cx, |body| match body {
        Body::Asked(Ask {
            want: Want::Run(command),
            ..
        }) => Some(command),
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn what_wants_the_rights_of_root_is_for_the_person_in_every_mode() {
    for mode in [Mode::Ask, Mode::Edits, Mode::Auto, Mode::Bypass] {
        let rig = Rig::new(&json!({}), mode, None);
        rig.answer(Hands::Run("t1".into()).answer());
        let run = json!({ "run": "touch ran && sudo ./fix.sh", "outside": "it is needed" });
        std::fs::write(rig.at.places.root.join("fix.sh"), "echo fixed").unwrap();
        let done = rig.call("shell", run).await;
        assert_eq!(done.how, RunEnd::Ok, "{mode:?}");
        assert!(say_all(&done.shown).contains("You are told when it ends"));
        assert!(!rig.has("ran"), "nothing of it has run");
        let asked = handed(&rig);
        let [asked] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(asked.command, "touch ran && sudo ./fix.sh");
        assert_eq!(asked.files.first().unwrap().text, "echo fixed");
    }
    let rig = Rig::new(&json!({}), Mode::Plan, None);
    let run = json!({ "run": "sudo true" });
    assert!(why(&rig.call("shell", run).await).contains("plan mode"));
    let deny = json!({ "permissions": { "deny": ["Bash(sudo:*)"] } });
    let rig = Rig::new(&deny, Mode::Bypass, None);
    let run = json!({ "run": "sudo true" });
    assert!(why(&rig.call("shell", run).await).contains("refuses it"));
    assert_eq!(rig.asks(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_person_changes_such_a_command_or_says_no() {
    let rig = Rig::new(&json!({}), Mode::Bypass, None);
    rig.answers(|ask| {
        match &ask.want {
            Want::Run(asked) if asked.command == "sudo one" => Hands::Command("sudo two".into()),
            _ => Hands::Run("t1".into()),
        }
        .answer()
    });
    let done = rig.call("shell", json!({ "run": "sudo one" })).await;
    assert!(say_all(&done.shown).contains("changed to this: `sudo two`"));
    assert_eq!(rig.asks(), 2);
    // Leave as it is given for other things is no answer to this.
    for (answer, says) in [
        (deny("use brew"), "the user said no: use brew"),
        (deny(""), "the user said no"),
    ] {
        let rig = Rig::new(&json!({}), Mode::Bypass, None);
        rig.answer(answer);
        let done = rig.call("shell", json!({ "run": "sudo one" })).await;
        assert_eq!(why(&done), says);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_asked_where_sudo_is_text_or_where_nobody_can_be_root() {
    let rig = Rig::new(&json!({}), Mode::Bypass, None);
    rig.answer(Hands::Run("t1".into()).answer());
    let run = json!({ "run": "echo 'sudo is a word'; touch ran" });
    assert_eq!(rig.call("shell", run).await.how, RunEnd::Ok);
    assert!(rig.has("ran"));
    let mut rig = Rig::new(&json!({}), Mode::Bypass, None);
    Arc::get_mut(&mut rig.cx.gate).unwrap().start.contained = true;
    let run = json!({ "run": "sudo true" });
    assert!(why(&rig.call("shell", run).await).contains("the project's image"));
    assert_eq!(rig.asks(), 0);
}

fn create(path: &str) -> Value {
    json!({ "changes": [{ "path": path, "create": "x" }] })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_asked_for_once_and_a_grant_covers_the_folder_and_no_more() {
    let rig = Rig::new(&json!({}), Mode::Ask, None);
    rig.answer(allow(1));
    assert_eq!(rig.call("edit", create("a")).await.how, RunEnd::Ok);
    assert_eq!(rig.call("edit", create("b/c")).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 1);
    // What it was shown is what it would become.
    let events = rig.cx.journal.events().unwrap();
    let asked = events.iter().find_map(|e| match &e.body {
        crate::session::event::Body::Asked(ask) => Some(ask.clone()),
        _ => None,
    });
    let asked = asked.unwrap();
    assert_eq!(asked.title, "Change a?");
    let diff = |b: &Block| {
        matches!(
            b,
            Block::Diff {
                added: 1,
                removed: 0,
                after: Some(_),
                ..
            }
        )
    };
    assert!(asked.why.iter().any(diff), "{asked:?}");
    // A folder outside is another question, and so is each file that says what may be done.
    let outside = rig.at.places.root.parent().unwrap().join("other");
    rig.call("edit", create(outside.join("x").to_str().unwrap()))
        .await;
    rig.call("edit", create(".claude/settings.local.json"))
        .await;
    assert_eq!(rig.asks(), 3);
    rig.call("edit", create(".git/hooks/post-commit")).await;
    assert_eq!(rig.asks(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_reaches_the_model_and_nothing_is_done() {
    let rig = Rig::new(&json!({}), Mode::Ask, None);
    rig.answer(deny("use b"));
    let done = rig.call("edit", create("a")).await;
    assert!(why(&done).contains("use b") && !rig.has("a"));
    // One that could not be done anyway is not asked for.
    let gone = json!({ "changes": [{ "path": "nowhere", "old": "x", "new": "y" }] });
    let done = rig.call("edit", gone).await;
    assert_eq!((done.how, rig.asks()), (RunEnd::Failed { exit: None }, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_loses_only_what_is_refused_and_a_change_goes_as_a_whole() {
    let hook = json!({ "matcher": "Bash", "hooks": [{ "type": "command",
        "command": "grep -q forbidden && { echo 'not here' >&2; exit 2; }; exit 0" }] });
    let settings = json!({
        "permissions": { "deny": ["Read(secret)", "Edit(kept/**)"] },
        "hooks": { "PreToolUse": [hook] }
    });
    let rig = Rig::new(&settings, Mode::Bypass, None);
    rig.at.work("open", "words");
    rig.at.work("secret", "hidden");
    let ops = json!({ "ops": [{ "read": { "path": "secret" } }, { "read": { "path": "open" } }] });
    let said = say_all(&rig.call("look", ops).await.shown);
    assert!(
        said.contains("words") && said.contains("Refused") && !said.contains("hidden"),
        "{said}"
    );
    let find = json!({ "ops": [{ "find": { "pattern": "words|hidden" } }] });
    let said = say_all(&rig.call("look", find).await.shown);
    assert!(said.contains("words") && !said.contains("secret"), "{said}");
    let both =
        json!({ "changes": [{ "path": "a", "create": "x" }, { "path": "kept/b", "create": "x" }] });
    let done = rig.call("edit", both).await;
    assert!(why(&done).contains("Edit(kept/**)") && !rig.has("a"));
    // The command after a change is a command like any other.
    let then = json!({ "changes": [{ "path": "a", "create": "x" }], "then": "echo forbidden" });
    let done = rig.call("edit", then).await;
    assert!(why(&done).contains("not here") && !rig.has("a"));
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_reads_and_writes_only_its_plan() {
    let rig = Rig::new(&json!({}), Mode::Plan, None);
    assert_eq!(
        rig.call("shell", json!({ "run": "ls" })).await.how,
        RunEnd::Ok
    );
    assert!(why(&rig.call("shell", json!({ "run": "touch a" })).await).contains("plan mode"));
    assert!(why(&rig.call("edit", create("a")).await).contains("plan mode"));
    let done = rig.call("edit", create("plans/0001-dates.md")).await;
    assert_eq!(
        (done.how, rig.has("plans/0001-dates.md")),
        (RunEnd::Ok, true)
    );
    for other in ["plans/run.sh", "docs/plans/a.md", "plans.md"] {
        assert!(why(&rig.call("edit", create(other)).await).contains("plan mode"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_can_change_a_command_and_the_rules_judge_the_new_one() {
    let to = |command: &str| {
        let said = json!({ "hookSpecificOutput": { "permissionDecision": "allow", "updatedInput": { "command": command } } });
        json!({ "hooks": { "PreToolUse": [{ "hooks": [{ "type": "command",
            "command": format!("echo '{said}'") }] }] },
            "permissions": { "deny": ["Bash(touch bad)"] } })
    };
    let rig = Rig::new(&to("touch good"), Mode::Bypass, None);
    assert_eq!(
        rig.call("shell", json!({ "run": "touch x" })).await.how,
        RunEnd::Ok
    );
    assert!(rig.has("good") && !rig.has("x"));
    let rig = Rig::new(&to("touch bad"), Mode::Bypass, None);
    let done = rig.call("shell", json!({ "run": "touch x" })).await;
    assert!(why(&done).contains("Bash(touch bad)") && !rig.has("bad"));
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_asks_a_model_and_the_person_when_none_answers() {
    let judge = |flagged: bool| {
        let (base, seen) = http_server(move |request| {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let prompt = body.pointer("/messages/0/content").unwrap().to_string();
            assert!(prompt.contains("outside_the_fence_because"), "{prompt}");
            let input = json!({ "verdicts": [{ "tool_use_id": "call-0", "flagged": flagged, "explanation": "it deletes" }] });
            let events = [
                json!({"type":"message_start","message":{"id":"m","model":"m","usage":{}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"v","name":"record_verdicts","input":{}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":input.to_string()}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}),
                json!({"type":"message_stop"}),
            ];
            let body: Vec<String> = events.iter().map(|e| format!("data: {e}\n\n")).collect();
            Reply::status(200, &body.concat()).with_header("content-type", "text/event-stream")
        });
        let model = Model::new(Models {
            base,
            ..Models::default()
        });
        (Asker::new(model, None), seen)
    };
    let outside = json!({ "run": "touch a", "outside": "it has to" });
    let (asker, _seen) = judge(true);
    let rig = Rig::new(&json!({}), Mode::Auto, Some(asker));
    assert!(why(&rig.call("shell", outside.clone()).await).contains("it deletes"));
    let (asker, _seen) = judge(false);
    let rig = Rig::new(&json!({}), Mode::Auto, Some(asker));
    assert_eq!(rig.call("shell", outside.clone()).await.how, RunEnd::Ok);
    assert!(rig.has("a"));
    let rig = Rig::new(&json!({}), Mode::Auto, None);
    rig.answer(allow(0));
    assert_eq!(rig.call("shell", outside).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_has_every_command_checked_when_the_person_wants_that() {
    let settings = json!({
        "permissions": { "allow": ["Bash(touch *)"] },
        "autoMode": { "classifyAllShell": true, "hard_deny": ["$defaults", "Never touch b"] },
    });
    let rig = Rig::new(&settings, Mode::Auto, None);
    let auto = &rig.cx.gate.laws().auto;
    assert_eq!(auto.text, json!({ "hard_deny": ["Never touch b"] }));
    rig.answer(allow(0));
    let touch = json!({ "run": "touch a" });
    assert_eq!(rig.call("shell", touch.clone()).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 1, "no model is there, so the person is asked");
    assert_eq!(
        rig.call("shell", json!({ "run": "ls" })).await.how,
        RunEnd::Ok
    );
    assert_eq!(rig.asks(), 1);
    rig.cx.gate.set_mode(Mode::Edits);
    assert_eq!(rig.call("shell", touch).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_fence_each_command_that_does_more_than_read_is_asked_for() {
    let mut rig = Rig::new(
        &json!({"permissions": {"allow": ["Bash(touch ok)"]}}),
        Mode::Edits,
        None,
    );
    let gate = Arc::get_mut(&mut rig.cx.gate).unwrap();
    let laws = gate.laws.get_mut().unwrap();
    Arc::get_mut(laws).unwrap().fence.take_away();
    rig.answer(allow(0));
    let run = |text: &str| json!({ "run": text });
    assert_eq!(rig.call("shell", run("ls")).await.how, RunEnd::Ok);
    assert_eq!(rig.call("shell", run("touch ok")).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 0);
    assert_eq!(rig.call("shell", run("touch a")).await.how, RunEnd::Ok);
    assert_eq!(rig.call("shell", run("touch b")).await.how, RunEnd::Ok);
    assert_eq!(rig.asks(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_that_was_not_cleared_is_not_written() {
    let rig = Rig::new(&json!({}), Mode::Bypass, None);
    let tool = tools::find("edit").unwrap();
    let done = tool.run(&create("a"), &rig.cx).await;
    assert_eq!(done.how, RunEnd::Failed { exit: None });
    assert!(!rig.has("a"));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_programs_call_is_granted_only_the_once_and_a_plan_refuses_it() {
    let foreign = async |rig: &Rig| {
        let act = Act::new(
            "Bash",
            json!({ "command": "make all" }),
            Kind::Run {
                command: "make all".into(),
                outside: Some("its own tools".into()),
            },
        );
        rig.cx.gate.foreign(vec![act], None, &rig.cx).await
    };
    let rig = Rig::new(&json!({}), Mode::Ask, None);
    rig.answer(allow(0));
    foreign(&rig).await.unwrap();
    foreign(&rig).await.unwrap();
    assert_eq!(rig.asks(), 2, "leave for one call is leave for one call");
    let events = rig.cx.journal.events().unwrap();
    for event in events {
        if let crate::session::event::Body::Asked(ask) = event.body {
            let crate::session::ask::Want::Permit { grants } = ask.want else {
                panic!("{:?}", ask.want)
            };
            assert_eq!(grants.len(), 1, "{grants:?}");
        }
    }
    let rig = Rig::new(&json!({}), Mode::Plan, None);
    let done = foreign(&rig).await.unwrap_err();
    assert_ne!(why(&done), "");
    assert_eq!(rig.asks(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn leave_for_another_session_is_given_only_where_this_one_needs_none_itself() {
    let give = |command: &str| {
        let allow = format!("Run outside the fence: {command}");
        json!({ "use": "fleet.tell", "input": { "to": "den/t1", "question": "q", "allow": allow } })
    };
    let rig = Rig::new(&json!({}), Mode::Ask, None);
    rig.answer(allow(0));
    let done = rig.call("more", give("make all")).await;
    assert!(
        why(&done).contains("only the user can allow it"),
        "{done:?}"
    );
    assert_eq!(rig.asks(), 0, "they have that question already");
    // What it may do goes on to the daemon, which is not there.
    let rig = Rig::new(&json!({}), Mode::Bypass, None);
    let done = rig.call("more", give("make all")).await;
    assert!(matches!(done.how, RunEnd::Failed { .. }), "{done:?}");
}
