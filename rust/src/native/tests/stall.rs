//! A session waits for many things and holds no thread for any of them. All of it runs here on one
//! thread, with one more for the short pieces that read or compute, and what is waited for comes
//! only once both have had a turn: a wait that holds either of them would never end.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use super::*;
use crate::model::pool::blocking;
use crate::session::event::RunEnd;

/// Past this, what has not ended never will: far more than a machine full of work needs.
const NEVER: Duration = Duration::from_mins(2);
const SOON: Duration = Duration::from_millis(5);

/// Do `work` with those two threads.
fn on_two_threads<F: Future<Output = ()>>(work: impl FnOnce() -> F + Send + 'static) {
    let (done, ended) = mpsc::channel();
    let at_work = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(work());
        runtime.shutdown_background();
        done.send(()).unwrap();
    });
    match ended.recv_timeout(NEVER) {
        Err(RecvTimeoutError::Timeout) => panic!("something waits and holds its thread"),
        // It failed: say with what.
        Err(RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(at_work.join().unwrap_err());
        }
        Ok(()) => {}
    }
}

/// Where those who wait write that they do, and find that they may go on.
#[derive(Debug, Clone)]
struct Gate(PathBuf);

impl Gate {
    fn wait(&self, name: &str) {
        std::fs::write(self.0.join(name), "").unwrap();
    }

    fn is_open(&self) -> bool {
        self.0.join("open").exists()
    }

    /// The same for a shell.
    fn command(&self, name: &str) -> String {
        let at = self.0.display();
        format!("touch '{at}/{name}'; until [ -e '{at}/open' ]; do sleep 0.05; done")
    }

    /// Open it once `many` wait, by a task that needs both threads for each look.
    async fn keeper(self, many: usize) {
        while !self.is_open() {
            tokio::time::sleep(SOON).await;
            let gate = self.clone();
            blocking(move || {
                if std::fs::read_dir(&gate.0).unwrap().count() == many {
                    gate.wait("open");
                }
            })
            .await;
        }
    }
}

fn gate(dir: &Path, name: &str) -> Gate {
    let at = dir.join(name);
    std::fs::create_dir_all(&at).unwrap();
    Gate(at)
}

#[test]
fn a_wait_that_holds_a_thread_never_ends() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().to_owned();
    on_two_threads(async move || {
        let holds = |name| {
            let gate = gate(&at, name);
            tokio::spawn(gate.clone().keeper(1));
            move || {
                gate.wait("one");
                let until = Instant::now() + Duration::from_millis(500);
                while !gate.is_open() && Instant::now() < until {
                    std::thread::sleep(SOON);
                }
                gate.is_open()
            }
        };
        assert!(!holds("on the thread of all")());
        assert!(!blocking(holds("beside it")).await);
        let awaited = gate(&at, "on none");
        awaited.wait("one");
        awaited.clone().keeper(1).await;
        assert!(awaited.is_open());
    });
}

#[test]
fn a_session_waits_for_a_model_a_command_a_hook_and_a_person_on_no_thread() {
    let dir = tempfile::tempdir().unwrap();
    let [of_hook, model] = ["hook", "model"].map(|name| gate(dir.path(), name));
    on_two_threads(async move || {
        let hook = json!({ "type": "command", "command": of_hook.command("one") });
        let hooks = json!({ "PreToolUse": [{ "matcher": "Read", "hooks": [hook] }] });
        let settings = json!({ "hooks": hooks });
        let question = json!({ "question": "How long?", "recommended": "90 days",
            "undoable": false, "options": ["30 days", "90 days"] });
        // A command writes nowhere but in the project.
        let in_project = Gate("gate".into());
        let script = vec![
            Says::Call("shell", json!({ "run": in_project.command("one") })),
            Says::Call("look", json!({ "ops": [{ "read": { "path": "." } }] })),
            Says::Call("ask", question),
            Says::Once(model.0.clone(), "there"),
        ];
        let mut rig = Rig::with(&[("claude/settings.json", &settings)], script);
        let gates = [gate(&rig.work, "gate"), of_hook, model];
        for gate in &gates {
            tokio::spawn(gate.clone().keeper(1));
        }
        let content = vec![Block::text("go")];
        rig.ordered(What::Say { content }).await.unwrap();
        while rig.journal.now().asks.is_empty() {
            tokio::time::sleep(SOON).await;
        }
        let ask = rig.journal.now().asks[0].id.clone();
        let value = json!({ "answer": "30 days" });
        rig.ordered(What::Answer { ask, value }).await.unwrap();
        rig.quiet(4).await;
        assert_eq!(rig.end(), TurnEnd::Done, "{:#?}", rig.bodies());
        for gate in &gates {
            assert!(
                gate.is_open(),
                "nothing waited at {gate:?}: {:#?}",
                rig.bodies()
            );
        }
        rig.running = None;
    });
}

#[test]
fn many_commands_and_servers_are_waited_for_at_once() {
    const MANY: usize = 24;
    let dir = tempfile::tempdir().unwrap();
    let gate = gate(dir.path(), "commands");
    on_two_threads(async move || {
        let (_dir, cx) = tools::testkit::cx();
        // It opens for none of them before all have begun.
        tokio::spawn(gate.clone().keeper(MANY));
        let commands = futures_util::future::join_all((0..MANY).map(|one| {
            let input = json!({ "run": gate.command(&one.to_string()) });
            let cx = cx.clone();
            async move { tools::find("shell").unwrap().run(&input, &cx).await }
        }));
        let plain = async |command: String, args: Vec<String>| {
            let mut out = std::process::Command::new(command);
            out.args(args);
            out
        };
        let server = mcp::tests::fake(true);
        let client = mcp::Client::start(&server, plain).await.unwrap();
        let (nothing, stop) = (json!({}), Cancel::default());
        let hangs =
            futures_util::future::join_all((0..MANY).map(|_| client.call("hang", &nothing, &stop)));
        let ran = async {
            let ran = commands.await;
            stop.cancel();
            ran
        };
        let (hung, ran) = tokio::join!(hangs, ran);
        assert!(hung.iter().all(Result::is_err));
        for done in ran {
            assert_eq!(done.how, RunEnd::Ok, "{:?}", done.shown);
        }
    });
}
