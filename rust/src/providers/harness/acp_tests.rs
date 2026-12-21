use super::*;
use crate::providers::harness::fake_acp::{Behaviour, Fake, Script, spawn};

fn task(dir: &Path) -> Task {
    Task {
        prompt: "map the auth flow".to_owned(),
        cwd: dir.to_path_buf(),
        model: None,
        policy: Policy::RESEARCH,
        resume: None,
    }
}

fn config(dir: &Path, policy: Policy) -> Config {
    let mut c = Config::new(policy, vec![dir.to_path_buf()]);
    c.idle_timeout = Duration::from_millis(400);
    c.heartbeat = Duration::from_millis(40);
    c.cancel_grace = Duration::from_millis(300);
    c
}

fn updates(events: &[Event]) -> Vec<TaskUpdate> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Update(u) => Some(u.clone()),
            Event::Heartbeat { .. } => None,
        })
        .collect()
}

async fn run(
    script: Script,
    policy: Policy,
    mutate: impl FnOnce(&mut Task, &mut Config),
) -> (Result<Outcome, AcpError>, Vec<Event>, Fake) {
    let dir = tempfile::tempdir().unwrap();
    let (transport, fake) = spawn(script);
    let mut t = task(dir.path());
    t.policy = policy;
    let mut c = config(dir.path(), policy);
    mutate(&mut t, &mut c);
    let mut events = Vec::new();
    let result = run_task(transport, c, &t, &CancelToken::new(), &mut |e| {
        events.push(e);
    })
    .await;
    (result, events, fake)
}

fn selected(answer: &Value) -> Option<String> {
    answer
        .pointer("/result/outcome/optionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[tokio::test]
async fn a_prompt_streams_text_tools_the_session_and_the_end() {
    let (result, events, fake) =
        run(Script::new(Behaviour::Stream), Policy::RESEARCH, |_, _| {}).await;
    let outcome = result.unwrap();
    assert_eq!(outcome.session, "sess_fake_1");
    assert_eq!(outcome.text, "Found three files.");
    assert_eq!(outcome.stop, StopReason::EndTurn);
    assert_eq!(
        updates(&events),
        vec![
            TaskUpdate::Session("sess_fake_1".to_owned()),
            TaskUpdate::Text("Found ".to_owned()),
            TaskUpdate::Tool {
                name: "Reading main.rs".to_owned(),
                status: "pending".to_owned()
            },
            TaskUpdate::Tool {
                name: "Reading main.rs".to_owned(),
                status: "completed".to_owned()
            },
            TaskUpdate::Text("three files.".to_owned()),
            TaskUpdate::Done {
                text: "Found three files.".to_owned()
            },
        ],
        "the malformed line in the stream was skipped, not fatal"
    );
    let prompt = fake.request("session/prompt").unwrap();
    assert_eq!(
        prompt
            .pointer("/params/prompt/0/text")
            .and_then(Value::as_str),
        Some("map the auth flow")
    );
}

#[tokio::test]
async fn capabilities_follow_the_policy_and_no_token_or_write_is_ever_offered() {
    let (result, _, fake) = run(Script::new(Behaviour::Stream), Policy::RESEARCH, |_, _| {}).await;
    result.unwrap();
    let init = fake.request("initialize").unwrap();
    assert_eq!(init.pointer("/params/protocolVersion"), Some(&json!(1)));
    assert_eq!(
        init.pointer("/params/clientCapabilities"),
        Some(&json!({ "fs": { "readTextFile": true, "writeTextFile": false }, "terminal": false }))
    );
    assert!(!fake.methods().contains(&"authenticate".to_owned()));

    let blind = Policy {
        read: false,
        ..Policy::RESEARCH
    };
    let (result, _, fake) = run(Script::new(Behaviour::Stream), blind, |_, _| {}).await;
    result.unwrap();
    assert_eq!(
        fake.request("initialize")
            .unwrap()
            .pointer("/params/clientCapabilities/fs/readTextFile"),
        Some(&json!(false))
    );
}

#[tokio::test]
async fn research_grants_read_search_and_fetch_and_denies_the_rest() {
    let kinds = vec![
        "read", "search", "fetch", "edit", "execute", "delete", "move", "other",
    ];
    let (result, events, fake) = run(
        Script::new(Behaviour::Ask(kinds.clone())),
        Policy::RESEARCH,
        |_, _| {},
    )
    .await;
    result.unwrap();
    let answers: Vec<Option<String>> = fake.answers().iter().map(selected).collect();
    let allow = Some("allow-once".to_owned());
    let reject = Some("reject-once".to_owned());
    assert_eq!(
        answers,
        vec![
            allow.clone(),
            allow.clone(),
            allow,
            reject.clone(),
            reject.clone(),
            reject.clone(),
            reject.clone(),
            reject
        ],
        "kinds {kinds:?}; never allow_always"
    );
    let verdicts: Vec<bool> = updates(&events)
        .into_iter()
        .filter_map(|u| match u {
            TaskUpdate::Permission { granted, .. } => Some(granted),
            _ => None,
        })
        .collect();
    assert_eq!(
        verdicts,
        vec![true, true, true, false, false, false, false, false]
    );
}

#[tokio::test]
async fn a_widened_policy_grants_what_it_names() {
    let policy = Policy {
        write: true,
        ..Policy::RESEARCH
    };
    let (result, _, fake) = run(
        Script::new(Behaviour::Ask(vec!["edit", "execute"])),
        policy,
        |_, _| {},
    )
    .await;
    result.unwrap();
    let answers: Vec<Option<String>> = fake.answers().iter().map(selected).collect();
    assert_eq!(
        answers,
        vec![
            Some("allow-once".to_owned()),
            Some("reject-once".to_owned())
        ],
        "write is widened, shell is not"
    );
}

#[test]
fn decide_is_a_closed_table() {
    let r = Policy::RESEARCH;
    for kind in ["read", "search", "fetch", "think"] {
        assert!(decide(r, kind), "{kind}");
    }
    for kind in [
        "edit",
        "delete",
        "move",
        "execute",
        "switch_mode",
        "other",
        "",
        "future_kind",
    ] {
        assert!(!decide(r, kind), "{kind}");
    }
    let all = Policy {
        read: true,
        search_web: true,
        write: true,
        shell: true,
    };
    assert!(decide(all, "other") && decide(all, "execute") && decide(all, "edit"));
}

#[tokio::test]
async fn file_reads_are_served_inside_the_roots_only() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("notes.txt");
    std::fs::write(&inside, "one\ntwo\nthree\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "no").unwrap();

    let (transport, fake) = spawn(Script::new(Behaviour::ReadFiles(vec![
        inside.to_string_lossy().into_owned(),
        secret.to_string_lossy().into_owned(),
    ])));
    let t = task(dir.path());
    run_task(
        transport,
        config(dir.path(), Policy::RESEARCH),
        &t,
        &CancelToken::new(),
        &mut |_| {},
    )
    .await
    .unwrap();
    let answers = fake.answers();
    assert_eq!(
        answers[0]
            .pointer("/result/content")
            .and_then(Value::as_str),
        Some("one\ntwo\nthree\n")
    );
    assert!(answers[1].get("error").is_some(), "{:?}", answers[1]);
}

#[tokio::test]
async fn resume_loads_the_session_and_drops_the_replayed_history() {
    let (result, events, fake) = run(Script::new(Behaviour::Stream), Policy::RESEARCH, |t, _| {
        t.resume = Some("sess_fake_1".to_owned());
    })
    .await;
    let outcome = result.unwrap();
    assert_eq!(
        outcome.text, "Found three files.",
        "OLD HISTORY is not this turn's"
    );
    assert!(fake.methods().contains(&"session/load".to_owned()));
    assert!(!fake.methods().contains(&"session/new".to_owned()));
    assert!(
        !updates(&events)
            .iter()
            .any(|u| matches!(u, TaskUpdate::Text(t) if t.contains("OLD")))
    );
    assert_eq!(
        updates(&events)[0],
        TaskUpdate::Session("sess_fake_1".to_owned())
    );
}

#[tokio::test]
async fn resuming_a_session_the_agent_lost_is_session_not_found() {
    let (result, events, _) = run(Script::new(Behaviour::Stream), Policy::RESEARCH, |t, _| {
        t.resume = Some("nope".to_owned());
    })
    .await;
    assert!(
        matches!(result, Err(AcpError::SessionNotFound(_))),
        "{result:?}"
    );
    assert!(matches!(
        updates(&events).last(),
        Some(TaskUpdate::Failed(_))
    ));
}

#[tokio::test]
async fn resuming_without_load_support_is_unsupported() {
    let mut script = Script::new(Behaviour::Stream);
    script.load_session = false;
    let (result, _, _) = run(script, Policy::RESEARCH, |t, _| {
        t.resume = Some("sess_fake_1".to_owned());
    })
    .await;
    assert_eq!(
        result,
        Err(AcpError::Unsupported("session/load".to_owned()))
    );
}

#[tokio::test]
async fn a_named_model_is_set_when_it_is_not_already_current() {
    let (result, _, fake) = run(Script::new(Behaviour::Stream), Policy::RESEARCH, |t, _| {
        t.model = Some("gemini-4-hydrogen".to_owned());
    })
    .await;
    result.unwrap();
    assert_eq!(
        fake.request("session/set_model")
            .unwrap()
            .pointer("/params/modelId")
            .and_then(Value::as_str),
        Some("gemini-4-hydrogen")
    );
    let (result, _, fake) = run(Script::new(Behaviour::Stream), Policy::RESEARCH, |t, _| {
        t.model = Some("gemini-4-neon".to_owned());
    })
    .await;
    result.unwrap();
    assert!(!fake.methods().contains(&"session/set_model".to_owned()));
}

#[tokio::test]
async fn cancel_sends_session_cancel_and_ends_the_turn_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (transport, fake) = spawn(Script::new(Behaviour::UntilCancelled));
    let token = CancelToken::new();
    let t = task(dir.path());
    let canceller = token.clone();
    let result = run_task(
        transport,
        config(dir.path(), Policy::RESEARCH),
        &t,
        &token,
        &mut |e| {
            if matches!(&e, Event::Update(TaskUpdate::Text(_))) {
                canceller.cancel();
            }
        },
    )
    .await;
    assert_eq!(result, Err(AcpError::Cancelled));
    let cancel = fake.request("session/cancel").unwrap();
    assert!(
        cancel.get("id").is_none(),
        "session/cancel is a notification"
    );
}

#[tokio::test]
async fn an_agent_that_ignores_cancel_is_abandoned_after_the_grace() {
    let dir = tempfile::tempdir().unwrap();
    let (transport, _fake) = spawn(Script::new(Behaviour::IgnoreCancel));
    let token = CancelToken::new();
    let canceller = token.clone();
    let t = task(dir.path());
    let mut c = config(dir.path(), Policy::RESEARCH);
    c.idle_timeout = Duration::from_secs(30);
    let started = Instant::now();
    let result = run_task(transport, c, &t, &token, &mut |e| {
        if matches!(&e, Event::Update(TaskUpdate::Text(_))) {
            canceller.cancel();
        }
    })
    .await;
    assert_eq!(result, Err(AcpError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn an_agent_that_dies_mid_turn_is_a_clean_failure() {
    let (result, events, _) = run(
        Script::new(Behaviour::DieMidTurn),
        Policy::RESEARCH,
        |_, _| {},
    )
    .await;
    assert!(matches!(result, Err(AcpError::Died(_))), "{result:?}");
    let all = updates(&events);
    assert!(all.contains(&TaskUpdate::Text("partial".to_owned())));
    assert!(matches!(all.last(), Some(TaskUpdate::Failed(m)) if m.contains("ended")));
}

#[tokio::test]
async fn an_agent_that_never_answers_a_prompt_times_out() {
    let started = Instant::now();
    let (result, _, _) = run(Script::new(Behaviour::Silent), Policy::RESEARCH, |_, _| {}).await;
    assert!(matches!(result, Err(AcpError::Timeout(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_agent_that_never_answers_initialize_times_out() {
    let mut script = Script::new(Behaviour::Stream);
    script.mute = true;
    let (result, _, _) = run(script, Policy::RESEARCH, |_, c| {
        c.idle_timeout = Duration::from_millis(100);
    })
    .await;
    assert!(matches!(result, Err(AcpError::Timeout(m)) if m.contains("initialize")));
}

#[tokio::test]
async fn the_whole_turn_has_a_deadline_beyond_the_silence_limit() {
    let (result, _, _) = run(
        Script::new(Behaviour::Slow(Duration::from_secs(5))),
        Policy::RESEARCH,
        |_, c| {
            c.idle_timeout = Duration::from_secs(30);
            c.deadline = Some(Duration::from_millis(150));
        },
    )
    .await;
    assert!(matches!(result, Err(AcpError::Timeout(m)) if m.contains("limit")));
}

#[tokio::test]
async fn a_slow_turn_beats_a_heartbeat_to_keep_a_stream_alive() {
    let (result, events, _) = run(
        Script::new(Behaviour::Slow(Duration::from_millis(250))),
        Policy::RESEARCH,
        |_, c| c.idle_timeout = Duration::from_secs(5),
    )
    .await;
    result.unwrap();
    let beats = events
        .iter()
        .filter(|e| matches!(e, Event::Heartbeat { .. }))
        .count();
    assert!(beats >= 3, "{beats} heartbeats in 250 ms at 40 ms");
}

#[tokio::test]
async fn an_agent_that_needs_a_sign_in_is_reported_and_sent_no_token() {
    let mut script = Script::new(Behaviour::Stream);
    script.needs_sign_in = true;
    let (result, events, fake) = run(script, Policy::RESEARCH, |_, _| {}).await;
    assert_eq!(
        result,
        Err(AcpError::SignInNeeded {
            message: "Authentication required".to_owned(),
            methods: vec!["terminal-login".to_owned()],
        })
    );
    assert!(
        matches!(updates(&events).last(), Some(TaskUpdate::Failed(m)) if m.contains("sign in needed"))
    );
    assert!(!fake.methods().contains(&"authenticate".to_owned()));
}

#[tokio::test]
async fn another_protocol_version_is_refused() {
    let mut script = Script::new(Behaviour::Stream);
    script.version = 2;
    let (result, _, _) = run(script, Policy::RESEARCH, |_, _| {}).await;
    assert!(matches!(result, Err(AcpError::Protocol(_))), "{result:?}");
}

#[tokio::test]
async fn output_that_is_not_json_rpc_is_a_protocol_error() {
    let (tx, rx) = unbounded_channel::<Option<String>>();
    let (out, _keep) = unbounded_channel::<String>();
    for _ in 0..=MAX_MALFORMED_RUN + 1 {
        tx.send(Some("<html>".to_owned())).unwrap();
    }
    let mut client = Client::new(
        Transport::from_channels(rx, out),
        Config::new(Policy::RESEARCH, vec![]),
    );
    assert!(matches!(
        client.initialize().await,
        Err(AcpError::Protocol(_))
    ));
}

#[test]
fn the_model_list_reads_both_shapes() {
    let (models, current) = parse_models(&json!({
        "models": { "currentModelId": "a", "availableModels": [
            { "modelId": "a", "name": "A" }, { "modelId": "b" } ] }
    }));
    assert_eq!(current.as_deref(), Some("a"));
    assert_eq!(
        models,
        vec![
            AcpModel {
                id: "a".to_owned(),
                name: Some("A".to_owned())
            },
            AcpModel {
                id: "b".to_owned(),
                name: None
            }
        ]
    );
    let (models, current) = parse_models(&json!({
        "configOptions": [
            { "id": "mode", "options": [{ "value": "x" }] },
            { "id": "model", "category": "model", "currentValue": "m1",
              "options": [{ "value": "m1", "name": "M1" }] } ]
    }));
    assert_eq!(current.as_deref(), Some("m1"));
    assert_eq!(models.len(), 1);
}

#[test]
fn over_ssh_the_command_runs_remote_with_its_environment_quoted() {
    let local = Command {
        program: "agy".to_owned(),
        args: vec!["acp".to_owned(), "--add-dir".to_owned(), "/a b".to_owned()],
        env: vec![("HOME".to_owned(), "/h/x".to_owned())],
        over_ssh: None,
    };
    assert_eq!(launch_line(&local), ("agy".to_owned(), local.args.clone()));
    let remote = Command {
        over_ssh: Some("srv1".to_owned()),
        ..local
    };
    let (program, args) = launch_line(&remote);
    assert_eq!(program, "ssh");
    assert_eq!(&args[..3], ["-o", "BatchMode=yes", "srv1"]);
    assert_eq!(args[3], "HOME='/h/x' 'agy' 'acp' '--add-dir' '/a b'");
}

#[cfg(unix)]
mod child {
    use super::*;

    fn sh(script: &str, env: Vec<(String, String)>) -> Command {
        Command {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env,
            over_ssh: None,
        }
    }

    #[tokio::test]
    async fn a_real_child_answers_initialize_over_its_pipes() {
        let reply =
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}"#;
        let command = sh(&format!("read line; echo '{reply}'; sleep 5"), vec![]);
        let transport = Transport::spawn(&command).unwrap();
        let mut client = Client::new(transport, Config::new(Policy::RESEARCH, vec![]));
        client.initialize().await.unwrap();
    }

    #[tokio::test]
    async fn a_child_that_exits_is_died_with_its_stderr() {
        let transport = Transport::spawn(&sh("echo boom >&2; exit 3", vec![])).unwrap();
        let mut client = Client::new(transport, Config::new(Policy::RESEARCH, vec![]));
        match client.initialize().await {
            Err(AcpError::Died(why)) => assert!(why.contains("boom"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_login_environment_reaches_the_child() {
        let command = sh(
            r#"read line; echo "{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"$ZC_TEST_ROOT\"}}""#,
            vec![("ZC_TEST_ROOT".to_owned(), "/login/root".to_owned())],
        );
        let transport = Transport::spawn(&command).unwrap();
        let mut client = Client::new(transport, Config::new(Policy::RESEARCH, vec![]));
        assert_eq!(
            client.initialize().await,
            Err(AcpError::Rpc {
                code: -32603,
                message: "/login/root".to_owned()
            })
        );
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_hang() {
        let command = Command {
            program: "/nonexistent/zclaude-agent".to_owned(),
            args: vec![],
            env: vec![],
            over_ssh: None,
        };
        assert!(Transport::spawn(&command).is_err());
    }
}
