//! The MCP server driven over in-memory channels against the harness's fake ACP agent, in a
//! scratch zclaude home.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::LocalSet;

use super::server::{TOOL, VERSIONS, serve};
use super::task::{ANSWER_LIMIT, Backend};
use crate::model::paths::Home;
use crate::providers::harness::fake_acp::{Behaviour, Fake, Script, spawn};

struct Rig {
    to_server: UnboundedSender<Option<String>>,
    from_server: UnboundedReceiver<String>,
    fake: Rc<RefCell<Option<Fake>>>,
    dir: tempfile::TempDir,
}

impl Rig {
    /// A server over a scratch home; `logins` is written to the store when `Some`.
    fn new(script: Script, logins: bool, room: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        if logins {
            std::fs::create_dir_all(dir.path().join("harness")).unwrap();
            std::fs::write(
                dir.path().join("harness/logins.json"),
                json!({"logins": [{"profile": "g1", "root": dir.path().join("g1-env")}]})
                    .to_string(),
            )
            .unwrap();
        }
        let fake = Rc::new(RefCell::new(None));
        let held = Rc::clone(&fake);
        let backend = Backend {
            home: Home::at(dir.path()),
            machine: "testbox".to_owned(),
            cwd: dir.path().to_path_buf(),
            has_room: Arc::new(move |_| room),
            connect: Box::new(move |_, _| {
                let (transport, seen) = spawn(script.clone());
                *held.borrow_mut() = Some(seen);
                Ok(transport)
            }),
            heartbeat: Duration::from_millis(40),
            idle: Duration::from_secs(10),
        };
        let (to_server, input) = unbounded_channel();
        let (output, from_server) = unbounded_channel();
        tokio::task::spawn_local(serve(input, output, Rc::new(backend)));
        Self {
            to_server,
            from_server,
            fake,
            dir,
        }
    }

    fn send(&self, message: &Value) {
        self.to_server.send(Some(message.to_string())).unwrap();
    }

    fn call(&self, id: u64, args: &Value, token: Option<&str>) {
        let mut params = json!({ "name": TOOL, "arguments": args });
        if let Some(token) = token {
            params["_meta"] = json!({ "progressToken": token });
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params }));
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.from_server.recv())
            .await
            .expect("the server answered")
            .expect("the server is open");
        serde_json::from_str(&line).unwrap()
    }

    /// Messages up to and including the answer to `id`.
    async fn until_answer(&mut self, id: u64) -> (Vec<Value>, Value) {
        let mut before = Vec::new();
        loop {
            let message = self.next().await;
            if message.get("id") == Some(&json!(id)) {
                return (before, message);
            }
            before.push(message);
        }
    }
}

fn text_of(answer: &Value) -> String {
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn local<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(LocalSet::new().run_until(future))
}

#[test]
fn the_handshake_negotiates_a_version_and_lists_the_one_tool() {
    local(async {
        let mut rig = Rig::new(Script::new(Behaviour::Stream), true, true);
        rig.send(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}));
        let init = rig.next().await;
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "zclaude");
        rig.send(&json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}));
        assert_eq!(rig.next().await["result"]["protocolVersion"], VERSIONS[0]);
        rig.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        rig.send(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}));
        let list = rig.next().await;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "antigravity_task");
        assert_eq!(tools[0]["inputSchema"]["required"], json!(["prompt"]));
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["mode"]["enum"],
            json!(["research", "plan"])
        );
        rig.send(&json!({"jsonrpc":"2.0","id":4,"method":"ping"}));
        assert_eq!(rig.next().await["result"], json!({}));
        rig.send(&json!({"jsonrpc":"2.0","id":5,"method":"resources/list"}));
        assert_eq!(rig.next().await["error"]["code"], -32601);
    });
}

#[test]
fn a_call_streams_progress_and_returns_the_answer_with_its_transcript() {
    local(async {
        let mut rig = Rig::new(Script::new(Behaviour::Stream), true, true);
        rig.call(7, &json!({"prompt": "how many files?"}), Some("tok-1"));
        let (progress, answer) = rig.until_answer(7).await;
        assert_ne!(progress.len(), 0);
        let mut last = 0;
        for note in &progress {
            assert_eq!(note["method"], "notifications/progress");
            assert_eq!(note["params"]["progressToken"], "tok-1");
            let n = note["params"]["progress"].as_u64().unwrap();
            assert!(n > last, "progress only rises");
            last = n;
        }
        assert_eq!(answer["result"]["isError"], false);
        let text = text_of(&answer);
        assert!(text.starts_with("Found three files."), "{text}");
        let path = text.split("Transcript: ").nth(1).unwrap().trim();
        let kept = std::fs::read_to_string(path).unwrap();
        assert!(
            path.ends_with("harness/transcripts/sess_fake_1.jsonl"),
            "{path}"
        );
        assert!(kept.contains(r#""kind":"done""#) && kept.contains("three files"));
        // The agent was asked under the research policy: no write capability offered.
        let fake = rig.fake.borrow();
        let init = fake.as_ref().unwrap().request("initialize").unwrap();
        assert_eq!(
            init["params"]["clientCapabilities"]["fs"]["writeTextFile"],
            false
        );
    });
}

#[test]
fn a_quiet_call_sends_heartbeats_as_progress() {
    local(async {
        let mut rig = Rig::new(
            Script::new(Behaviour::Slow(Duration::from_millis(300))),
            true,
            true,
        );
        rig.call(8, &json!({"prompt": "slow"}), Some("seven"));
        let (progress, answer) = rig.until_answer(8).await;
        let beats = progress
            .iter()
            .filter(|n| {
                n["params"]["message"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("working"))
            })
            .count();
        assert!(beats >= 3, "{beats} heartbeats in 300 ms at 40 ms");
        assert_eq!(answer["result"]["isError"], false);
        // No token, no notification.
        rig.call(9, &json!({"prompt": "slow"}), None);
        let (quiet, _) = rig.until_answer(9).await;
        assert_eq!(quiet.len(), 0);
    });
}

#[test]
fn a_long_answer_is_cut_and_the_whole_is_in_the_transcript() {
    local(async {
        let long = format!("HEAD{}TAIL", "z".repeat(ANSWER_LIMIT * 2));
        let mut rig = Rig::new(Script::new(Behaviour::Text(long.clone())), true, true);
        rig.call(1, &json!({"prompt": "big"}), None);
        let (_, answer) = rig.until_answer(1).await;
        let text = text_of(&answer);
        assert!(text.len() < ANSWER_LIMIT + 1024, "{} bytes", text.len());
        assert!(text.starts_with("HEAD") && text.contains("bytes omitted"));
        assert!(text.contains("TAIL\n\n---"));
        let path = text.split("Transcript: ").nth(1).unwrap().trim();
        let kept = std::fs::read_to_string(path).unwrap();
        assert!(
            kept.len() > ANSWER_LIMIT * 2,
            "the transcript holds the whole answer"
        );
    });
}

#[test]
fn a_cancel_stops_the_agent_and_gets_no_answer() {
    local(async {
        let mut rig = Rig::new(Script::new(Behaviour::UntilCancelled), true, true);
        rig.call(11, &json!({"prompt": "long"}), Some("t"));
        let first = rig.next().await; // the session's start, so the task is running
        assert_eq!(first["method"], "notifications/progress");
        rig.send(&json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":11,"reason":"user"}}));
        // The server stays up and says nothing about 11.
        rig.send(&json!({"jsonrpc":"2.0","id":12,"method":"ping"}));
        let (between, pong) = rig.until_answer(12).await;
        assert!(between.iter().all(|m| m.get("id") != Some(&json!(11))));
        assert_eq!(pong["result"], json!({}));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            rig.fake
                .borrow()
                .as_ref()
                .unwrap()
                .methods()
                .contains(&"session/cancel".to_owned())
        );
        while let Ok(late) = rig.from_server.try_recv() {
            assert!(
                !late.contains(r#""id":11"#),
                "a cancelled call is not answered: {late}"
            );
        }
    });
}

#[test]
fn no_login_and_a_signed_out_login_say_what_to_do() {
    local(async {
        let mut rig = Rig::new(Script::new(Behaviour::Stream), false, true);
        rig.call(1, &json!({"prompt": "q"}), None);
        let (_, none) = rig.until_answer(1).await;
        assert_eq!(none["result"]["isError"], true);
        let text = text_of(&none);
        assert!(
            text.contains("sign-in") && text.contains("zclaude open"),
            "{text}"
        );
        assert!(
            rig.fake.borrow().is_none(),
            "no agent was started without a login"
        );

        let mut script = Script::new(Behaviour::Stream);
        script.needs_sign_in = true;
        let mut out = Rig::new(script, true, true);
        out.call(2, &json!({"prompt": "q"}), None);
        let (_, answer) = out.until_answer(2).await;
        assert_eq!(answer["result"]["isError"], true);
        assert!(text_of(&answer).contains("needs a sign-in"));
    });
}

#[test]
fn a_login_without_room_is_not_used_and_bad_calls_are_protocol_errors() {
    local(async {
        let mut rig = Rig::new(Script::new(Behaviour::Stream), true, false);
        rig.call(1, &json!({"prompt": "q"}), None);
        let (_, answer) = rig.until_answer(1).await;
        assert!(text_of(&answer).contains("usage limit"));
        assert!(rig.fake.borrow().is_none());
        rig.call(2, &json!({}), None);
        assert_eq!(rig.next().await["error"]["code"], -32602);
        rig.send(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"other","arguments":{}}}));
        assert_eq!(rig.next().await["error"]["code"], -32602);
        let missing = rig.dir.path().join("nope");
        rig.call(4, &json!({"prompt": "q", "cwd": missing}), None);
        let (_, bad_cwd) = rig.until_answer(4).await;
        assert_eq!(bad_cwd["result"]["isError"], true);
    });
}
