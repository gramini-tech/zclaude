//! The MCP server driven over in-memory channels, against a daemon on a scratch home whose
//! Antigravity is the fake one.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::LocalSet;

use super::fleet::Fleet;
use super::server::{VERSIONS, serve};
use super::task::{ANSWER_LIMIT, Backend, TOOL};
use crate::harness::agent::fake::{Agy, login};
use crate::harness::desk::{self, Call};
use crate::link::{Links, Pace};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::router_state::{RouterState, hostname};
use crate::router::listen;
use crate::router::server::{self, Router};
use crate::router::sessions::testkit::on_threads;

const TOKEN: &str = "zcr_test-token-0123456789abcdef";

struct Rig {
    to_server: UnboundedSender<Option<String>>,
    from_server: UnboundedReceiver<String>,
    agy: Agy,
    dir: tempfile::TempDir,
}

/// A daemon for the home, on a thread of its own, as long as the test's process lives.
fn daemon(dir: &std::path::Path) {
    let (home, person) = (Home::at(dir), dir.to_owned());
    let (send, bound) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        run.block_on(async move {
            let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let env = Env::from_pairs([
                ("HOME", person.to_str().unwrap()),
                ("PATH", &Agy::path(&person)),
            ]);
            let program = crate::native::tools::testkit::program(&person);
            let url = format!("http://127.0.0.1:{port}");
            let mut router = Router::new(TOKEN.into(), "http://127.0.0.1:9");
            router.links = Some(Arc::new(Links::new(home.clone(), env.clone(), Pace::USUAL)));
            router.sessions = Some(on_threads(home.clone(), url, env, program, TOKEN, |_| {}));
            router.home = Some(person);
            let state = RouterState {
                pid: std::process::id(),
                port,
                token: TOKEN.into(),
                host: hostname(),
                started_at_ms: 1,
            };
            state.write(&home).unwrap();
            send.send(()).unwrap();
            server::serve(listener, Arc::new(router)).await.unwrap();
        });
    });
    bound.recv().unwrap();
}

impl Rig {
    /// A server over a scratch home; a login is in the store when `logins`.
    fn new(logins: bool, room: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        if logins {
            login(dir.path(), "g1");
        }
        let agy = Agy::install(dir.path());
        daemon(dir.path());
        let backend = Backend {
            home: Home::at(dir.path()),
            machine: "testbox".to_owned(),
            cwd: dir.path().to_path_buf(),
            has_room: Arc::new(move |_| room),
            start_daemon: Arc::new(|| {}),
            heartbeat: Duration::from_millis(40),
        };
        let (to_server, input) = unbounded_channel();
        let (output, from_server) = unbounded_channel();
        tokio::task::spawn_local(serve(input, output, Rc::new(backend)));
        Self {
            to_server,
            from_server,
            agy,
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
        let line = tokio::time::timeout(Duration::from_secs(15), self.from_server.recv())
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
        .enable_all()
        .build()
        .unwrap()
        .block_on(LocalSet::new().run_until(future))
}

#[test]
fn the_handshake_negotiates_a_version_and_lists_the_one_tool() {
    local(async {
        let mut rig = Rig::new(true, true);
        rig.send(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}));
        let init = rig.next().await;
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "cdeck");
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
        let mut rig = Rig::new(true, true);
        rig.call(7, &json!({"prompt": "how many files?"}), Some("tok-1"));
        let (progress, answer) = rig.until_answer(7).await;
        assert_ne!(progress.len(), 0, "{answer}");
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
        assert!(text.starts_with("Hello there."), "{text}");
        let path = text.split("Transcript: ").nth(1).unwrap().trim();
        let kept = std::fs::read_to_string(path).unwrap();
        assert!(path.ends_with("log.jsonl"), "{path}");
        assert!(kept.contains(r#""event":"ended""#) && kept.contains("Hello there."));
        assert_eq!(rig.agy.prompts(), ["how many files?"]);
    });
}

#[test]
fn a_quiet_call_sends_heartbeats_as_progress() {
    local(async {
        let mut rig = Rig::new(true, true);
        rig.agy.does("slow");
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
        assert!(beats >= 3, "{beats} heartbeats in 1 s at 40 ms");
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
        let mut rig = Rig::new(true, true);
        rig.agy.says(&long);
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
        let mut rig = Rig::new(true, true);
        rig.agy.does("cancel");
        rig.call(11, &json!({"prompt": "long"}), Some("t"));
        let first = rig.next().await; // the session's start, so the task is running
        assert_eq!(first["method"], "notifications/progress");
        rig.send(&json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":11,"reason":"user"}}));
        // The server stays up and says nothing about 11.
        rig.send(&json!({"jsonrpc":"2.0","id":12,"method":"ping"}));
        let (between, pong) = rig.until_answer(12).await;
        assert!(between.iter().all(|m| m.get("id") != Some(&json!(11))));
        assert_eq!(pong["result"], json!({}));
        for _ in 0..400 {
            if rig.agy.count("session/cancel") > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(rig.agy.count("session/cancel") > 0);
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
        let mut rig = Rig::new(false, true);
        rig.call(1, &json!({"prompt": "q"}), None);
        let (_, none) = rig.until_answer(1).await;
        assert_eq!(none["result"]["isError"], true);
        let text = text_of(&none);
        assert!(
            text.contains("sign-in") && text.contains("cdeck open"),
            "{text}"
        );
        assert_eq!(
            rig.agy.sent().len(),
            0,
            "no agent was started without a login"
        );

        let mut out = Rig::new(true, true);
        out.agy.does("signin");
        out.call(2, &json!({"prompt": "q"}), None);
        let (_, answer) = out.until_answer(2).await;
        assert_eq!(answer["result"]["isError"], true);
        assert!(text_of(&answer).contains("needs a sign-in"), "{answer}");
    });
}

#[test]
fn a_login_without_room_is_not_used_and_bad_calls_are_protocol_errors() {
    local(async {
        let mut rig = Rig::new(true, false);
        rig.call(1, &json!({"prompt": "q"}), None);
        let (_, answer) = rig.until_answer(1).await;
        assert!(text_of(&answer).contains("usage limit"));
        assert_eq!(rig.agy.sent().len(), 0);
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

#[test]
fn the_fleet_is_a_server_of_three_tools_whose_calls_go_to_the_session_s_door() {
    local(async {
        let door = desk::open(|call: Call| async move {
            match call.fleet.as_str() {
                "who" => Ok(format!("den: up {}", call.input)),
                _ => Err("Nobody is called that.".to_owned()),
            }
        });
        let serves = |at: Option<String>| {
            let env = Env::from_pairs(at.iter().map(|at| (desk::VAR, at.as_str())));
            let (to_server, input) = unbounded_channel();
            let (output, from_server) = unbounded_channel::<String>();
            tokio::task::spawn_local(serve(input, output, Rc::new(Fleet::live(&env))));
            (to_server, from_server)
        };
        let ask = async |rig: &mut (UnboundedSender<Option<String>>, UnboundedReceiver<String>),
                         method: &str,
                         params: Value| {
            let message = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
            rig.0.send(Some(message.to_string())).unwrap();
            serde_json::from_str::<Value>(&rig.1.recv().await.unwrap()).unwrap()
        };
        let call = |name: &str| json!({ "name": name, "arguments": { "a": 1 } });
        let mut rig = serves(Some(door.as_ref().unwrap().address()));
        let list = ask(&mut rig, "tools/list", json!({})).await;
        let names = list["result"]["tools"].as_array().unwrap().iter();
        let names: Vec<&str> = names.map(|tool| tool["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["who", "tell", "note", "recall", "start"]);
        assert!(list["result"]["tools"][1]["inputSchema"]["properties"]["allow"].is_object());
        let who = ask(&mut rig, "tools/call", call("who")).await;
        assert_eq!(text_of(&who), "den: up {\"a\":1}");
        let tell = ask(&mut rig, "tools/call", call("tell")).await;
        assert_eq!(
            (tell["result"]["isError"].as_bool(), text_of(&tell).as_str()),
            (Some(true), "Nobody is called that.")
        );
        let other = ask(&mut rig, "tools/call", call("stop")).await;
        assert_eq!(other["error"]["code"], -32602);
        let gone = ask(&mut serves(None), "tools/call", call("who")).await;
        assert_eq!(text_of(&gone), desk::GONE);
    });
}
