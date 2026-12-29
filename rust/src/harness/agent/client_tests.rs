//! The wire, against the fake agent and against real children.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::fake::{Behaviour, Script, Trouble, spawn};
use super::super::skills::Skills;
#[cfg(unix)]
use super::Launch;
use super::{AcpError, Client, Heard, Request, Transport, mcp_servers, session_info};
use crate::native::mcp::{How, Http, Server, Speaks};

fn cwd() -> PathBuf {
    PathBuf::from("/work")
}

/// The answer to a request, while somebody listens: that is what reads it.
async fn answer(client: &mut Client, request: &mut Request) -> Value {
    loop {
        tokio::select! {
            answer = request.answered(Duration::from_secs(5)) => return answer.unwrap(),
            heard = client.heard() => assert!(matches!(heard, Some(Heard::Note(_))), "{heard:?}"),
        }
    }
}

#[tokio::test]
async fn a_prompt_streams_its_updates_and_ends_with_its_answer() {
    let (transport, fake) = spawn(Script::new(Behaviour::Stream));
    let mut client = Client::new(transport);
    let info = client.initialize().await.unwrap();
    assert_eq!(info.name, "fake-agent");
    assert!(info.skills.has(Skills::LOAD));
    assert!(info.skills.has(Skills::SYSTEM_PROMPT));
    assert!(!info.skills.has(Skills::HTTP_MCP));
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    assert_eq!(opened.id, "fake-session");
    let mut request = client
        .prompt(&opened.id, &[json!({ "type": "text", "text": "hi" })])
        .unwrap();
    let mut kinds = Vec::new();
    let answer = loop {
        tokio::select! {
            answer = request.answered(Duration::from_secs(5)) => break answer,
            heard = client.heard() => match heard {
                Some(Heard::Note(message)) => kinds.push(
                    message["params"]["update"]["sessionUpdate"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
                other => panic!("nothing else is asked: {other:?}"),
            },
        }
    };
    assert_eq!(answer.unwrap()["stopReason"], "end_turn");
    assert_eq!(
        kinds,
        [
            "agent_message_chunk",
            "tool_call",
            "tool_call_update",
            "agent_message_chunk",
        ]
    );
    assert_eq!(
        fake.request("session/prompt").unwrap()["params"]["prompt"][0]["text"],
        "hi"
    );
}

#[tokio::test]
async fn load_passes_over_the_replayed_history_and_a_lost_session_is_not_found() {
    let (transport, fake) = spawn(Script::new(Behaviour::Text("go on".to_owned())));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client
        .load_session("fake-session", &cwd(), &[], Some("rules"))
        .await
        .unwrap();
    assert_eq!(opened.id, "fake-session");
    assert!(fake.request("session/load").is_some());
    let system = &fake.request("session/load").unwrap()["params"]["systemPrompt"];
    assert_eq!(system["mode"], "append");
    assert_eq!(system["content"][0]["text"], "rules");
    // Nothing of the replay is left to be heard.
    assert!(
        tokio::time::timeout(Duration::from_millis(100), client.heard())
            .await
            .is_err(),
        "the replay was passed over"
    );
    assert_eq!(
        client.load_session("gone", &cwd(), &[], None).await,
        Err(AcpError::NotFound("Session not found: nope".to_owned()))
    );
}

#[tokio::test]
async fn set_model_and_set_option_ask_what_the_specification_says() {
    let (transport, fake) = spawn(Script::new(Behaviour::Text("x".to_owned())));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    client.set_model(&opened.id, "model-b").await.unwrap();
    client
        .set_option(&opened.id, "effort", &json!("high"))
        .await
        .unwrap();
    let set = fake.request("session/set_model").unwrap();
    assert_eq!(
        set["params"],
        json!({ "sessionId": "fake-session", "modelId": "model-b" })
    );
    let option = fake.request("session/set_config_option").unwrap();
    assert_eq!(
        option["params"],
        json!({ "sessionId": "fake-session", "configId": "effort", "value": "high" })
    );
}

#[tokio::test]
async fn cancel_is_a_notification_and_the_answer_is_waited_for_elsewhere() {
    let (transport, fake) = spawn(Script::new(Behaviour::UntilCancelled));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    let mut request = client.prompt(&opened.id, &[]).unwrap();
    assert!(matches!(client.heard().await, Some(Heard::Note(_))));
    client.cancel(&opened.id).unwrap();
    assert_eq!(
        answer(&mut client, &mut request).await["stopReason"],
        "cancelled"
    );
    let cancel = fake.request("session/cancel").unwrap();
    assert!(cancel.get("id").is_none(), "it is a notification");
}

#[tokio::test]
async fn a_sign_in_is_reported_and_nothing_is_ever_sent_to_sign_in_with() {
    let mut script = Script::new(Behaviour::Text("x".to_owned()));
    script.trouble = Some(Trouble::SignIn);
    let (transport, fake) = spawn(script);
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    assert_eq!(
        client.new_session(&cwd(), &[], None).await,
        Err(AcpError::SignInNeeded {
            message: "Authentication required".to_owned(),
            methods: vec!["terminal-login".to_owned()],
        })
    );
    assert!(
        !fake
            .methods()
            .iter()
            .any(|method| method.contains("authenticate"))
    );
}

#[tokio::test]
async fn another_protocol_version_is_a_protocol_error() {
    let mut script = Script::new(Behaviour::Text("x".to_owned()));
    script.version = 2;
    let (transport, _) = spawn(script);
    let mut client = Client::new(transport);
    assert!(matches!(
        client.initialize().await,
        Err(AcpError::Protocol(_))
    ));
}

#[tokio::test]
async fn output_that_is_not_json_rpc_ends_the_stream() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    let (out, _keep) = tokio::sync::mpsc::unbounded_channel::<String>();
    for _ in 0..=super::MAX_MALFORMED_RUN + 1 {
        tx.send(Some("<html>".to_owned())).unwrap();
    }
    let mut client = Client::new(Transport::from_channels(rx, out));
    assert!(matches!(
        client.initialize().await,
        Err(AcpError::Protocol(_))
    ));
    assert!(!client.is_open());
}

#[tokio::test]
async fn an_agent_that_never_answers_a_call_times_out() {
    let mut script = Script::new(Behaviour::Text("x".to_owned()));
    script.trouble = Some(Trouble::Mute);
    let (transport, _) = spawn(script);
    let mut client = Client::new(transport);
    client.hurry(Duration::from_millis(100));
    assert!(matches!(
        client.initialize().await,
        Err(AcpError::Timeout(method)) if method == "initialize"
    ));
}

#[tokio::test]
async fn a_prompt_nobody_answers_ends_in_silence_for_whoever_waits() {
    let (transport, _) = spawn(Script::new(Behaviour::Silent));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    let mut request = client.prompt(&opened.id, &[]).unwrap();
    let started = std::time::Instant::now();
    assert!(matches!(
        request.answered(Duration::from_millis(200)).await,
        Err(AcpError::Timeout(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    // The request is still the one in flight: its answer is still waited for.
    assert!(client.is_open());
}

#[tokio::test]
async fn an_agent_that_dies_mid_turn_is_heard_as_gone_and_the_answer_with_it() {
    let (transport, _) = spawn(Script::new(Behaviour::DieMidTurn));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    let mut request = client.prompt(&opened.id, &[]).unwrap();
    let heard = tokio::time::timeout(Duration::from_secs(5), client.heard())
        .await
        .expect("it is heard");
    assert!(matches!(heard, Some(Heard::Note(_))));
    assert!(matches!(
        client.heard().await,
        Some(Heard::Gone(AcpError::Died(_)))
    ));
    assert!(matches!(
        request.answered(Duration::from_secs(1)).await,
        Err(AcpError::Died(_))
    ));
    assert!(client.heard().await.is_none());
}

#[tokio::test]
async fn an_agent_that_answers_and_ends_at_once_has_answered() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    let (out, _keep) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut client = Client::new(Transport::from_channels(rx, out));
    let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": "done" });
    tx.send(Some(answer.to_string())).unwrap();
    tx.send(None).unwrap();
    assert_eq!(client.call("ask", json!({})).await, Ok(json!("done")));
    assert!(matches!(
        client.heard().await,
        Some(Heard::Gone(AcpError::Died(_)))
    ));
}

#[tokio::test]
async fn a_call_keeps_what_was_heard_meanwhile() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    let (out, _keep) = tokio::sync::mpsc::unbounded_channel::<String>();
    let note = json!({
        "jsonrpc": "2.0", "method": "session/update",
        "params": { "sessionId": "s", "update": { "sessionUpdate": "plan", "entries": [] } },
    });
    let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1 } });
    tx.send(Some(note.to_string())).unwrap();
    tx.send(Some(answer.to_string())).unwrap();
    let mut client = Client::new(Transport::from_channels(rx, out));
    client.initialize().await.unwrap();
    assert!(matches!(client.heard().await, Some(Heard::Note(_))));
    assert!(client.is_open());
}

#[test]
fn session_info_reads_both_shapes_and_the_servers_are_passed_as_taken() {
    let result = json!({
        "sessionId": "s",
        "models": { "currentModelId": "m", "availableModels": [{ "modelId": "m", "name": "M" }] },
        "configOptions": [{
            "id": "pick", "name": "Pick", "category": "mode", "type": "select", "currentValue": "b",
            "options": [
                { "value": "a", "name": "A" },
                { "group": "slow", "name": "Slow", "options": [{ "value": "b", "name": "B" }] },
            ],
        }, { "id": "flag", "name": "Flag", "type": "boolean", "currentValue": true }],
    });
    let info = session_info(&result);
    assert_eq!(info.current_model.as_deref(), Some("m"));
    assert_eq!(info.models[0].name.as_deref(), Some("M"));
    assert_eq!(info.options.len(), 1, "booleans are passed over");
    assert_eq!(
        info.options[0].choices,
        [
            ("a".to_owned(), "A".to_owned()),
            ("b".to_owned(), "B".to_owned())
        ]
    );

    let servers = [
        Server {
            name: "one".to_owned(),
            how: How::Program {
                command: "npx".to_owned(),
                args: vec!["-y".to_owned()],
                env: [("K".to_owned(), "V".to_owned())].into(),
            },
            limit: None,
        },
        Server {
            name: "two".to_owned(),
            how: How::Http(Http {
                url: "https://example.invalid/mcp".to_owned(),
                ..Http::default()
            }),
            limit: None,
        },
        Server {
            name: "agent".to_owned(),
            how: How::Http(Http {
                speaks: Speaks::Agent,
                ..Http::default()
            }),
            limit: None,
        },
    ];
    let (taken, left) = mcp_servers(&servers, false);
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0]["env"], json!([{ "name": "K", "value": "V" }]));
    assert_eq!(left, ["two", "agent"]);
    let (taken, left) = mcp_servers(&servers, true);
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[1]["type"], "http");
    assert_eq!(left, ["agent"], "a server of tools is all that it knows");
}

#[tokio::test]
async fn an_agent_s_own_request_is_heard_and_answered_by_id() {
    let (transport, fake) = spawn(Script::new(Behaviour::ReadFiles(vec!["a.txt".to_owned()])));
    let mut client = Client::new(transport);
    client.initialize().await.unwrap();
    let opened = client.new_session(&cwd(), &[], None).await.unwrap();
    let mut request = client.prompt(&opened.id, &[]).unwrap();
    let ask = match client.heard().await {
        Some(Heard::Ask { id, method, params }) => {
            assert_eq!(method, "fs/read_text_file");
            assert_eq!(params["path"], "a.txt");
            id
        }
        other => panic!("{other:?}"),
    };
    client.reply(&ask, &json!({ "content": "first" })).unwrap();
    answer(&mut client, &mut request).await;
    assert_eq!(fake.answers()[0]["result"]["content"], "first");
}

#[cfg(unix)]
mod child {
    use super::*;

    fn launch(
        script: &str,
        env: Vec<(String, String)>,
        shell: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    ) -> Launch {
        Launch {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), script.to_owned()],
            shell,
            env,
            cwd: PathBuf::from("/"),
        }
    }

    #[tokio::test]
    async fn a_real_child_answers_initialize_over_its_pipes() {
        let reply = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#;
        let command = launch(
            &format!("read line; echo '{reply}'; sleep 5"),
            vec![],
            vec![],
        )
        .command();
        let mut client = Client::new(Transport::spawn(command).unwrap());
        let info = client.initialize().await.unwrap();
        assert!(info.skills.has(Skills::LOAD));
    }

    #[tokio::test]
    async fn a_child_that_exits_is_died_with_its_stderr() {
        let command = launch("echo boom >&2; exit 3", vec![], vec![]).command();
        let mut client = Client::new(Transport::spawn(command).unwrap());
        match client.initialize().await {
            Err(AcpError::Died(why)) => assert!(why.contains("boom"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_shell_s_variables_are_the_child_s_and_the_login_s_reach_it() {
        let script = r#"read line; echo "{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"$ZC_TEST_ROOT|$HOME|$PATH\"}}""#;
        let shell = vec![(
            std::ffi::OsString::from("PATH"),
            std::ffi::OsString::from("/usr/bin:/bin"),
        )];
        let command = launch(
            script,
            vec![("ZC_TEST_ROOT".to_owned(), "/login/root".to_owned())],
            shell,
        )
        .command();
        let mut client = Client::new(Transport::spawn(command).unwrap());
        assert_eq!(
            client.initialize().await,
            Err(AcpError::Rpc {
                code: -32603,
                message: "/login/root||/usr/bin:/bin".to_owned(),
            })
        );
    }

    #[tokio::test]
    async fn a_dropped_transport_ends_the_child_and_what_outlives_the_grace_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("echo $$ >'{}'; trap '' TERM; sleep 60", pid.display());
        let command = launch(&script, vec![], vec![]).command();
        let client = Client::new(Transport::spawn(command).unwrap());
        let started = std::time::Instant::now();
        drop(client);
        let alive = || {
            std::fs::read_to_string(&pid)
                .ok()
                .and_then(|pid| pid.trim().parse::<i32>().ok())
                .is_some_and(|pid| {
                    // Signal 0 asks whether it is there.
                    std::process::Command::new("/bin/kill")
                        .args(["-0", &pid.to_string()])
                        .status()
                        .is_ok_and(|status| status.success())
                })
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            while alive() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the child is ended");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_hang() {
        let command = Launch {
            program: PathBuf::from("/nonexistent/agent"),
            args: vec![],
            shell: vec![],
            env: vec![],
            cwd: PathBuf::from("/"),
        }
        .command();
        assert!(Transport::spawn(command).is_err());
    }
}
