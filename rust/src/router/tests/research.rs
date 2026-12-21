//! Research subagents end to end on scratch ports: served by `agy` over ACP as one delegated
//! task (a fake ACP agent), by a Google profile through the Gemini translator (a fake Gemini
//! HTTP server), or, when neither can, by the Anthropic account holding the role.
//!
//! The process's `HOME` must be a scratch one for these (the Google driver keeps its signature
//! store under the zclaude home it finds there).

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::model::roles::{Role, Settings};
use crate::model::tiers::Tier;
use crate::providers::google::prices;
use crate::providers::harness::fake_acp::{Behaviour, Fake, Script, spawn};
use crate::providers::{Billing, Credential, ProviderId};
use crate::router::attempt::Logins;
use crate::router::attribution::AgentCall;
use crate::router::harness::Host;
use crate::router::select::{Account, GoogleProfile, RoleView, Snapshot};
use crate::router::server::{self, Router};
use crate::router::tests::attempts::{OK_STREAM, fake};

const TOKEN: &str = "zcr_test-token-0123456789abcdef";
const PROMPT: &str = "Find every caller of router::rank::rank and say what each passes as the class, with file and line.";

// ---------------------------------------------------------------------------------------
// A fake Gemini.

#[derive(Clone)]
struct Seen {
    path: String,
    headers: HeaderMap,
    body: Value,
}

type Log = Arc<Mutex<Vec<Seen>>>;
type Gemini = Arc<dyn Fn(usize, &Seen) -> (u16, &'static str, String) + Send + Sync>;

/// Answers `script(nth, request)` to every call; records each.
async fn gemini(script: Gemini) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (log, script) = (Arc::clone(&seen), Arc::clone(&script));
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let (log, script) = (Arc::clone(&log), Arc::clone(&script));
                    async move {
                        let path = request.uri().path().to_owned();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let record = Seen {
                            path,
                            headers,
                            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                        };
                        let nth = {
                            let mut log = log.lock().unwrap();
                            log.push(record.clone());
                            log.len() - 1
                        };
                        let (status, kind, text) = script(nth, &record);
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", kind)
                                .body(Full::new(Bytes::from(text)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (base, log)
}

const SSE: &str = "text/event-stream";
const JSON: &str = "application/json";
const STREAM_TEXT: &str = include_str!("../../providers/translate/fixtures/gemini_stream_text.sse");
const STREAM_CALLS: &str =
    include_str!("../../providers/translate/fixtures/gemini_stream_calls.sse");
const PLAIN: &str = include_str!("../../providers/translate/fixtures/gemini_plain.json");

/// Google's 429 for the day's quota (the fixture of the verdict tests).
fn per_day() -> String {
    json!({"error": {"code": 429, "message": "Resource has been exhausted (e.g. check quota).",
        "status": "RESOURCE_EXHAUSTED", "details": [{"@type": "type.googleapis.com/google.rpc.QuotaFailure",
        "violations": [{"quotaMetric": "generativelanguage.googleapis.com/generate_content_free_tier_input_token_count",
        "quotaId": "GenerateContentInputTokensPerDayPerProjectPerModel-FreeTier"}]}]}})
    .to_string()
}

// ---------------------------------------------------------------------------------------
// The router.

struct Keys;

impl Logins for Keys {
    fn token(&self, profile: &str) -> Result<String, String> {
        Ok(format!("oat-{profile}"))
    }

    fn refuse(&self, _: &str) {}

    fn renewing(&self) -> bool {
        false
    }

    fn credential(
        &self,
        provider: ProviderId,
        profile: Option<&str>,
    ) -> Result<Credential, String> {
        match provider {
            ProviderId::Google => Ok(Credential::Secret(format!(
                "gkey-{}",
                profile.unwrap_or_default()
            ))),
            _ => self
                .token(profile.unwrap_or_default())
                .map(Credential::Secret),
        }
    }
}

fn google_profile(name: &str, billing: Billing, endpoint: Option<&str>) -> GoogleProfile {
    GoogleProfile {
        name: name.into(),
        identity: format!("google:{name}-proj"),
        billing,
        endpoint: endpoint.map(str::to_owned),
        models: vec![
            ("gemini-4-neon".into(), Tier::T2),
            ("gemini-4-hydrogen".into(), Tier::T3),
        ],
    }
}

/// `scout` holds researcher on Anthropic; `main` is the master; the extras are placed by the
/// test.
fn snapshot(google: Vec<GoogleProfile>, harness: &[&str]) -> Snapshot {
    let tiers = [Tier::T2, Tier::T3, Tier::T4];
    let mut accounts = vec![
        Account {
            name: "main".into(),
            provider: ProviderId::Anthropic,
            eligible: tiers.to_vec(),
        },
        Account {
            name: "scout".into(),
            provider: ProviderId::Anthropic,
            eligible: tiers.to_vec(),
        },
    ];
    let mut order = vec!["main".to_owned(), "scout".to_owned()];
    let mut roles: HashMap<String, Vec<Role>> = HashMap::from([
        ("main".into(), vec![Role::Master]),
        ("scout".into(), vec![Role::Researcher]),
    ]);
    for profile in &google {
        accounts.push(Account {
            name: profile.name.clone(),
            provider: ProviderId::Google,
            eligible: vec![Tier::T3, Tier::T4],
        });
        order.insert(0, profile.name.clone());
        roles.insert(profile.name.clone(), vec![Role::Researcher]);
    }
    Snapshot {
        accounts,
        ranked: tiers.iter().map(|t| (*t, order.clone())).collect(),
        google,
        harness: harness.iter().map(|h| (*h).to_owned()).collect(),
        roles: RoleView {
            of: roles,
            settings: Settings::default(),
            ..RoleView::default()
        },
        ..Snapshot::default()
    }
}

struct Rig {
    url: String,
    home: tempfile::TempDir,
    router: Arc<Router>,
}

impl Rig {
    fn ledger(&self) -> Vec<Value> {
        std::fs::read_to_string(self.home.path().join("router").join("ledger.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// A router on a scratch home with the given machine view. Subagents of `PROMPT` are expected.
async fn rig(
    anthropic: &str,
    snapshot: Snapshot,
    setup: impl FnOnce(&Path) -> Option<Host>,
) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let host = setup(home.path());
    let mut router = Router::new(TOKEN.into(), anthropic);
    router.home = Some(home.path().to_owned());
    router.logins = Arc::new(Keys);
    router.routing.lock().unwrap().snapshot = snapshot;
    router.harness = host.map(Arc::new);
    expect_subagent(&router);
    let router = Arc::new(router);
    let listener = server::bind(0, server::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::clone(&router)));
    Rig { url, home, router }
}

fn expect_subagent(router: &Router) {
    router.attribution.expect(
        vec![AgentCall {
            agent: "Explore".into(),
            prompt: PROMPT.into(),
        }],
        crate::model::time::now_ms().unsigned_abs(),
    );
}

/// A subagent's request: Claude Code's context block, then its prompt, then `later` turns.
fn turn(cwd: &Path, stream: bool, later: &[Value]) -> Value {
    let mut messages = vec![json!({ "role": "user", "content": [
        { "type": "text", "text": "<system-reminder>\nContents of CLAUDE.md\n</system-reminder>" },
        { "type": "text", "text": PROMPT }
    ] })];
    messages.extend(later.iter().cloned());
    json!({
        "model": "claude-haiku-5", "stream": stream, "max_tokens": 8000,
        "system": [{ "type": "text", "text": format!(
            "You are a file search specialist for Claude Code.\nPrimary working directory: {}\nIs a git repository: true",
            cwd.display()) }],
        "tools": [
            { "name": "Grep", "description": "Search file contents", "input_schema": { "type": "object", "properties": { "pattern": { "type": "string" } }, "required": ["pattern"] } },
            { "name": "Read", "description": "Read a file", "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } }, "required": ["file_path"] } }
        ],
        "messages": messages
    })
}

/// What a subagent sends after a tool ran: the call and its result, repository content.
fn tool_round(id: &str, name: &str, result: &str) -> Vec<Value> {
    vec![
        json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": id, "name": name, "input": {} }] }),
        json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "content": result }] }),
    ]
}

async fn send(url: &str, body: &Value, agent: Option<&str>) -> reqwest::Response {
    let mut request = reqwest::Client::new()
        .post(format!("{url}/v1/messages"))
        .header("authorization", "Bearer client")
        .header("x-zclaude-token", TOKEN)
        .header("x-zclaude-profile", "main")
        .header("x-claude-code-session-id", "sess-1");
    if let Some(agent) = agent {
        request = request.header("x-claude-code-agent-id", agent);
    }
    request.body(body.to_string()).send().await.unwrap()
}

/// The `(event, data)` pairs of an Anthropic SSE body.
fn events(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter_map(|block| {
            let name = block.lines().find_map(|l| l.strip_prefix("event: "))?;
            let data = block.lines().find_map(|l| l.strip_prefix("data: "))?;
            Some((name.to_owned(), serde_json::from_str(data).unwrap()))
        })
        .collect()
}

fn names(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(n, _)| n.as_str()).collect()
}

fn text_of(events: &[(String, Value)]) -> String {
    events
        .iter()
        .filter_map(|(_, d)| d.pointer("/delta/text").and_then(Value::as_str))
        .collect()
}

// ---------------------------------------------------------------------------------------
// A harness login: a fake ACP agent.

struct Agents {
    spawned: AtomicUsize,
    fakes: Mutex<Vec<Fake>>,
}

/// A host whose agent is the fake the `script` names for the nth task (`Err`: it cannot start).
fn host(
    home: &Path,
    script: impl Fn(usize) -> Result<Script, String> + Send + Sync + 'static,
) -> (Host, Arc<Agents>) {
    let agents = Arc::new(Agents {
        spawned: AtomicUsize::new(0),
        fakes: Mutex::new(Vec::new()),
    });
    let seen = Arc::clone(&agents);
    let connect = Arc::new(
        move |_: &crate::providers::harness::HarnessLogin, _: &Path| {
            let nth = seen.spawned.fetch_add(1, Ordering::SeqCst);
            let script = script(nth).map_err(std::io::Error::other)?;
            let (transport, fake) = spawn(script);
            seen.fakes.lock().unwrap().push(fake);
            Ok(transport)
        },
    );
    let mut host = Host::new(
        crate::model::paths::Home::at(home),
        "testbox".into(),
        home.to_owned(),
        connect,
    );
    host.heartbeat = Duration::from_millis(40);
    host.idle = Duration::from_secs(20);
    (host, agents)
}

/// `harness/logins.json` with one login, as the sign-in flow writes it.
fn login(home: &Path, profile: &str) {
    std::fs::create_dir_all(home.join("harness")).unwrap();
    std::fs::write(
        home.join("harness").join("logins.json"),
        json!({ "logins": [{ "profile": profile, "root": home.join(profile), "plan": "ultra" }] })
            .to_string(),
    )
    .unwrap();
}

fn anthropic_ok() -> crate::router::tests::attempts::Script {
    |_, _| (200, vec![("content-type", SSE)], OK_STREAM)
}

#[tokio::test]
async fn a_research_subagent_runs_as_one_agy_task_and_its_text_streams_back_as_sse() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_owned();
    let agents = Mutex::new(None);
    let rig = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        let (host, made) = host(home, |_| Ok(Script::new(Behaviour::Stream)));
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    let reply = send(&rig.url, &turn(&work, true, &[]), Some("agent-1")).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["content-type"], "text/event-stream");
    assert_eq!(reply.headers()["x-zclaude-target"], "agy.g1/g1");
    let body = reply.text().await.unwrap();
    let sse = events(&body);
    let kinds = names(&sse);
    assert_eq!(kinds.first(), Some(&"message_start"), "{body}");
    assert_eq!(kinds.last(), Some(&"message_stop"));
    assert!(kinds.contains(&"content_block_delta"));
    assert_eq!(text_of(&sse), "Found three files.", "the agent's text");
    let delta = sse.iter().find(|(n, _)| n == "message_delta").unwrap();
    assert_eq!(delta.1["delta"]["stop_reason"], "end_turn");
    assert!(delta.1["usage"]["output_tokens"].as_u64().unwrap() > 0);

    // One ACP task: the subagent's words without Claude Code's injected context, nothing of
    // its tools; no model call reached Anthropic.
    let fakes = agents.fakes.lock().unwrap();
    assert_eq!(fakes.len(), 1, "one task, one agent");
    assert_eq!(
        fakes[0].methods(),
        ["initialize", "session/new", "session/prompt"]
    );
    let prompt = fakes[0].request("session/prompt").unwrap();
    assert_eq!(prompt["params"]["prompt"][0]["text"], PROMPT);
    assert!(claude_seen.lock().unwrap().is_empty(), "nothing forwarded");

    let rows = rig.ledger();
    assert_eq!(rows.len(), 1, "one entry per subagent task: {rows:?}");
    assert_eq!(rows[0]["kind"], "harness");
    assert_eq!(rows[0]["account"], "g1");
    assert_eq!(rows[0]["agent"], "Explore");
    assert_eq!(rows[0]["role"], "researcher");
    assert_eq!(rows[0]["status"], 200);
    assert!(
        rows[0]["usage"]["output"].as_u64().unwrap() > 0,
        "usage reaches the ledger"
    );
}

#[tokio::test]
async fn a_follow_up_from_the_same_subagent_resumes_the_same_acp_session() {
    let (claude, _) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_owned();
    let agents = Mutex::new(None);
    let rig = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        let (host, made) = host(home, |_| Ok(Script::new(Behaviour::Stream)));
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    let first = send(&rig.url, &turn(&work, true, &[]), Some("agent-7")).await;
    assert_eq!(first.status(), 200);
    let _ = first.text().await.unwrap();
    let map = rig.home.path().join("router").join("harness-sessions.json");
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&map).unwrap()).unwrap();
    assert_eq!(kept["sessions"]["agent-7"]["session"], "sess_fake_1");
    assert_eq!(kept["sessions"]["agent-7"]["login"], "g1");

    let mut later = vec![json!({ "role": "assistant", "content": "Found three files." })];
    later.push(json!({ "role": "user", "content": "Now the tests too." }));
    let second = send(&rig.url, &turn(&work, true, &later), Some("agent-7")).await;
    assert_eq!(second.status(), 200);
    let sse = events(&second.text().await.unwrap());
    assert_eq!(
        text_of(&sse),
        "Found three files.",
        "the new turn's answer, not the replayed history"
    );
    let fakes = agents.fakes.lock().unwrap();
    assert_eq!(fakes.len(), 2);
    assert_eq!(
        fakes[1].methods(),
        ["initialize", "session/load", "session/prompt"],
        "the same session, loaded not made"
    );
    assert_eq!(
        fakes[1].request("session/load").unwrap()["params"]["sessionId"],
        "sess_fake_1"
    );
    assert_eq!(
        fakes[1].request("session/prompt").unwrap()["params"]["prompt"][0]["text"],
        "Now the tests too.",
        "a follow-up continues with the latest words"
    );
    assert_eq!(rig.ledger().len(), 2, "one entry per task");
}

#[tokio::test]
async fn a_login_that_needs_a_sign_in_or_cannot_start_hands_the_task_to_the_next_target() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_owned();
    let agents = Mutex::new(None);
    let rig = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        let (host, made) = host(home, |nth| match nth {
            0 => Ok(Script {
                needs_sign_in: true,
                ..Script::new(Behaviour::Stream)
            }),
            _ => Err("no such file or directory".to_owned()),
        });
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();

    let reply = send(&rig.url, &turn(&work, true, &[]), Some("agent-2")).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["x-zclaude-target"],
        "any/scout",
        "no output had started: the researcher account answers"
    );
    let _ = reply.text().await.unwrap();
    assert_eq!(*claude_seen.lock().unwrap(), ["Bearer oat-scout"]);
    assert_eq!(agents.spawned.load(Ordering::SeqCst), 1);

    // The login sits out: a second subagent does not start `agy` again.
    expect_subagent(&rig.router);
    let again = send(&rig.url, &turn(&work, true, &[]), Some("agent-3")).await;
    assert_eq!(again.headers()["x-zclaude-target"], "any/scout");
    let _ = again.text().await.unwrap();
    assert_eq!(agents.spawned.load(Ordering::SeqCst), 1, "sitting out");
    let out = rig
        .router
        .routing
        .lock()
        .unwrap()
        .penalties
        .sitting_out(crate::model::time::now_ms().unsigned_abs());
    assert!(
        out.iter()
            .any(|(name, _, _, why)| name == "agy.g1" && why.contains("sign-in")),
        "{out:?}"
    );
    let rows = rig.ledger();
    assert!(rows.iter().all(|r| r["kind"] == "anthropic"), "{rows:?}");
}

#[tokio::test]
async fn an_agent_that_never_starts_falls_through_and_one_that_dies_after_output_is_not_handed_off()
{
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_owned();
    let rig_a = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        Some(host(home, |_| Err("`agy` is not installed".into())).0)
    })
    .await;
    let reply = send(&rig_a.url, &turn(&work, true, &[]), None).await;
    assert_eq!(reply.headers()["x-zclaude-target"], "any/scout");
    let _ = reply.text().await.unwrap();
    assert_eq!(claude_seen.lock().unwrap().len(), 1);

    // Output began, then the agent died: the client has bytes, so an error event ends the
    // stream and nothing else answers.
    let rig_b = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        Some(host(home, |_| Ok(Script::new(Behaviour::DieMidTurn))).0)
    })
    .await;
    let reply = send(&rig_b.url, &turn(&work, true, &[]), Some("agent-9")).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["x-zclaude-target"], "agy.g1/g1");
    let body = reply.text().await.unwrap();
    let sse = events(&body);
    assert_eq!(text_of(&sse), "partial", "{body}");
    assert_eq!(names(&sse).last(), Some(&"error"), "{body}");
    assert!(!names(&sse).contains(&"message_stop"));
    assert_eq!(
        claude_seen.lock().unwrap().len(),
        1,
        "no hand-off after the first byte"
    );
    let rows = rig_b.ledger();
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0]["error"].as_str().unwrap().contains("agent"),
        "{rows:?}"
    );
}

#[tokio::test]
async fn a_login_without_room_is_not_offered_and_a_closed_client_cancels_the_task() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_owned();
    let agents = Mutex::new(None);
    // The login is in the store but the snapshot lists no harness login with room.
    let rig_a = rig(&claude, snapshot(Vec::new(), &[]), |home| {
        login(home, "g1");
        let (host, made) = host(home, |_| Ok(Script::new(Behaviour::UntilCancelled)));
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    let reply = send(&rig_a.url, &turn(&work, true, &[]), Some("agent-4")).await;
    assert_eq!(reply.headers()["x-zclaude-target"], "any/scout");
    let _ = reply.text().await.unwrap();
    assert_eq!(agents.spawned.load(Ordering::SeqCst), 0);
    assert_eq!(claude_seen.lock().unwrap().len(), 1);

    // With room: the stream is kept alive with pings while the agent works, and when the client
    // goes away the task is cancelled.
    let agents = Mutex::new(None);
    let rig_b = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        let (host, made) = host(home, |_| Ok(Script::new(Behaviour::UntilCancelled)));
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    let mut reply = send(&rig_b.url, &turn(&work, true, &[]), Some("agent-5")).await;
    assert_eq!(reply.headers()["x-zclaude-target"], "agy.g1/g1");
    let mut text = String::new();
    while !text.contains("event: ping") {
        let chunk = tokio::time::timeout(Duration::from_secs(10), reply.chunk())
            .await
            .expect("a ping within the heartbeat")
            .unwrap()
            .expect("the stream is open");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(text.contains("working"), "{text}");
    drop(reply);
    let fake_methods = || agents.fakes.lock().unwrap()[0].methods();
    for _ in 0..200 {
        if fake_methods().contains(&"session/cancel".to_owned()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the agent was never told to cancel: {:?}", fake_methods());
}

#[tokio::test]
async fn a_client_that_goes_away_cancels_the_task_without_waiting_for_the_next_event() {
    let (claude, _) = fake(anthropic_ok()).await;
    let cwd = tempfile::tempdir().unwrap();
    let agents = Mutex::new(None);
    let rig = rig(&claude, snapshot(Vec::new(), &["g1"]), |home| {
        login(home, "g1");
        let (mut host, made) = host(home, |_| Ok(Script::new(Behaviour::UntilCancelled)));
        host.heartbeat = Duration::from_secs(300);
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    let mut reply = send(&rig.url, &turn(cwd.path(), true, &[]), Some("agent-6")).await;
    let mut text = String::new();
    while !text.contains("working") {
        let chunk = tokio::time::timeout(Duration::from_secs(10), reply.chunk())
            .await
            .expect("the agent's first text")
            .unwrap()
            .expect("the stream is open");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    drop(reply);
    for _ in 0..200 {
        if agents.fakes.lock().unwrap()[0]
            .methods()
            .contains(&"session/cancel".to_owned())
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the agent was not told to cancel while it was quiet");
}

// ---------------------------------------------------------------------------------------
// A Google profile.

fn google_rig_snapshot(billing: Billing, endpoint: &str) -> Snapshot {
    snapshot(
        vec![google_profile("research", billing, Some(endpoint))],
        &[],
    )
}

const METERED: Billing = Billing::Metered {
    daily_budget_usd: 5.0,
};

#[tokio::test]
async fn a_research_subagent_is_translated_to_gemini_whole_and_back() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|_, _| (200, JSON, PLAIN.to_owned()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(METERED, &google), |_| None).await;
    let reply = send(&rig.url, &turn(cwd.path(), false, &[]), None).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["x-zclaude-target"],
        "google.research/research"
    );
    let message: Value = reply.json().await.unwrap();
    assert_eq!(message["type"], "message");
    assert_eq!(message["role"], "assistant");
    assert_eq!(message["content"][0]["type"], "text");
    assert_eq!(
        message["content"][0]["text"],
        "The router picks in router.rs:41."
    );
    assert_eq!(message["stop_reason"], "end_turn");

    let sent = log.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].path, "/v1beta/models/gemini-4-hydrogen:generateContent",
        "the cheapest model whose tier serves the request"
    );
    assert_eq!(sent[0].headers["x-goog-api-key"], "gkey-research");
    assert!(
        sent[0]
            .headers
            .keys()
            .all(|k| !k.as_str().starts_with("anthropic-")
                && k != "authorization"
                && k != "x-claude-code-session-id"),
        "Claude Code's identity is not forwarded: {:?}",
        sent[0].headers
    );
    assert!(
        sent[0].body.get("contents").is_some(),
        "Gemini's own request body"
    );
    assert!(sent[0].body.get("messages").is_none());
    assert!(claude_seen.lock().unwrap().is_empty());

    let rows = rig.ledger();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "google");
    assert_eq!(rows[0]["account"], "google:research-proj");
    assert_eq!(
        rows[0]["usage"]["input"], 200,
        "1200 prompt tokens, 1000 of them cached"
    );
    assert_eq!(rows[0]["usage"]["cacheRead"], 1000);
    assert_eq!(rows[0]["agent"], "Explore");
}

#[tokio::test]
async fn a_streamed_gemini_reply_reaches_claude_code_as_anthropic_sse_with_its_usage_in_the_ledger()
{
    let (claude, _) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|_, _| (200, SSE, STREAM_TEXT.to_owned()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(METERED, &google), |_| None).await;
    let reply = send(&rig.url, &turn(cwd.path(), true, &[]), None).await;
    assert_eq!(reply.status(), 200);
    let body = reply.text().await.unwrap();
    let sse = events(&body);
    assert_eq!(
        names(&sse),
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop"
        ],
        "{body}"
    );
    assert_eq!(
        text_of(&sse),
        "The router picks an account in router.rs:41."
    );
    assert_eq!(
        log.lock().unwrap()[0].path,
        "/v1beta/models/gemini-4-hydrogen:streamGenerateContent"
    );
    let rows = rig.ledger();
    assert_eq!(rows[0]["kind"], "google");
    assert_eq!(rows[0]["usage"]["input"], 800);
    assert_eq!(rows[0]["usage"]["output"], 52, "candidates and thoughts");
    assert_eq!(
        rows[0]["model"], "gemini-3-pro-preview",
        "the model Gemini answered as"
    );
}

#[tokio::test]
async fn a_tool_call_comes_back_whole_and_its_signature_goes_with_the_next_turn() {
    let (claude, _) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|nth, _| match nth {
        0 => (200, SSE, STREAM_CALLS.to_owned()),
        _ => (200, SSE, STREAM_TEXT.to_owned()),
    }))
    .await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(METERED, &google), |_| None).await;
    let reply = send(&rig.url, &turn(cwd.path(), true, &[]), None).await;
    let body = reply.text().await.unwrap();
    let sse = events(&body);
    let calls: Vec<&Value> = sse
        .iter()
        .filter(|(n, d)| n == "content_block_start" && d["content_block"]["type"] == "tool_use")
        .map(|(_, d)| &d["content_block"])
        .collect();
    assert_eq!(calls.len(), 2, "{body}");
    assert_eq!(calls[0]["name"], "Read");
    let id = calls[0]["id"].as_str().unwrap().to_owned();
    let delta = sse.iter().find(|(n, _)| n == "message_delta").unwrap();
    assert_eq!(delta.1["delta"]["stop_reason"], "tool_use");

    // The client runs the tool and continues: the function call goes back with its signature.
    let next = tool_round(&id, "Read", "fn main() {}");
    let reply = send(&rig.url, &turn(cwd.path(), true, &next), None).await;
    assert_eq!(reply.status(), 200);
    let _ = reply.text().await.unwrap();
    let sent = log.lock().unwrap();
    assert_eq!(sent.len(), 2);
    let parts = sent[1].body["contents"].to_string();
    assert!(
        parts.contains("sig-s2-call-1"),
        "the signature store: {parts}"
    );
    assert!(parts.contains("functionResponse"), "{parts}");
}

#[tokio::test]
async fn a_daily_quota_refusal_moves_on_and_the_profile_sits_out() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|_, _| (429, JSON, per_day()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(METERED, &google), |_| None).await;
    let reply = send(&rig.url, &turn(cwd.path(), true, &[]), None).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["x-zclaude-target"],
        "any/scout",
        "the next target answers"
    );
    let _ = reply.text().await.unwrap();
    assert_eq!(log.lock().unwrap().len(), 1, "one try, never a retry loop");
    assert_eq!(*claude_seen.lock().unwrap(), ["Bearer oat-scout"]);
    let out = rig
        .router
        .routing
        .lock()
        .unwrap()
        .penalties
        .sitting_out(crate::model::time::now_ms().unsigned_abs());
    assert!(
        out.iter()
            .any(|(name, _, until, _)| name == "google.research"
                && *until > crate::model::time::now_ms().unsigned_abs()),
        "{out:?}"
    );
    // Nothing Google refused counts as spent: the ledger has the answered row only.
    let rows = rig.ledger();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "anthropic");
}

#[tokio::test]
async fn a_surfaced_gemini_error_reaches_the_client_in_anthropics_shape() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let invalid = json!({"error": {"code": 400, "status": "INVALID_ARGUMENT",
        "message": "The input token count exceeds the maximum number of tokens allowed."}});
    let (google, _) = gemini(Arc::new(move |_, _| (400, JSON, invalid.to_string()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(METERED, &google), |_| None).await;
    let reply = send(&rig.url, &turn(cwd.path(), true, &[]), None).await;
    assert_eq!(
        reply.status(),
        400,
        "a client error is surfaced, not retried elsewhere"
    );
    let body: Value = reply.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("exceeds the maximum"),
        "the upstream's reason kept: {body}"
    );
    assert!(claude_seen.lock().unwrap().is_empty());
    let rows = rig.ledger();
    assert_eq!(rows[0]["status"], 400);
    assert_eq!(rows[0]["kind"], "google");
}

#[tokio::test]
async fn a_free_key_takes_research_without_repository_content_and_is_refused_it_with() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|_, _| (200, SSE, STREAM_TEXT.to_owned()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let rig = rig(&claude, google_rig_snapshot(Billing::Free, &google), |_| {
        None
    })
    .await;
    // A web or documentation question: the free key takes it.
    let plain = send(&rig.url, &turn(cwd.path(), true, &[]), None).await;
    assert_eq!(
        plain.headers()["x-zclaude-target"],
        "google.research/research"
    );
    let _ = plain.text().await.unwrap();
    assert_eq!(log.lock().unwrap().len(), 1);

    // The same subagent after it read the working tree: not Google's to see.
    let read = tool_round("t1", "Read", "fn main() {}");
    let repo = send(&rig.url, &turn(cwd.path(), true, &read), None).await;
    assert_eq!(
        repo.headers()["x-zclaude-target"],
        "any/scout",
        "repository content goes to the account that may see it"
    );
    let _ = repo.text().await.unwrap();
    assert_eq!(log.lock().unwrap().len(), 1, "Google was not sent it");
    assert_eq!(*claude_seen.lock().unwrap(), ["Bearer oat-scout"]);
}

#[tokio::test]
async fn nothing_but_a_research_subagent_ever_reaches_google_or_a_harness() {
    let (claude, claude_seen) = fake(anthropic_ok()).await;
    let (google, log) = gemini(Arc::new(|_, _| (200, JSON, PLAIN.to_owned()))).await;
    let cwd = tempfile::tempdir().unwrap();
    let agents = Mutex::new(None);
    let mut snap = google_rig_snapshot(METERED, &google);
    snap.harness = vec!["g1".into()];
    let rig = rig(&claude, snap, |home| {
        login(home, "g1");
        let (host, made) = host(home, |_| Ok(Script::new(Behaviour::Stream)));
        *agents.lock().unwrap() = Some(made);
        Some(host)
    })
    .await;
    let agents = agents.lock().unwrap().take().unwrap();
    // The main agent: same words, no subagent attribution (a different system prompt).
    let mut main = turn(cwd.path(), true, &[]);
    main["system"] = json!("You are Claude Code.");
    main["model"] = json!("claude-sonnet-5");
    main["messages"] = json!([{ "role": "user", "content": "survey the ranking" }]);
    let reply = send(&rig.url, &main, None).await;
    assert_eq!(reply.headers()["x-zclaude-target"], "session/own login");
    let _ = reply.text().await.unwrap();
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(agents.spawned.load(Ordering::SeqCst), 0);
    assert_eq!(claude_seen.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------
// A Google profile through the machine: key store, catalogue, ranking, ledger, counted windows.

/// A Gemini that lists two usable models and one embedding model, and answers a call with text.
fn models_then_text() -> Gemini {
    Arc::new(|_, request| {
        if request.path == "/v1beta/models" {
            let models = json!({ "models": [
                { "name": "models/gemini-4-neon", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/gemini-4-hydrogen", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/text-embedding-9", "supportedGenerationMethods": ["embedContent"] },
            ]});
            (200, JSON, models.to_string())
        } else {
            (200, SSE, STREAM_TEXT.to_owned())
        }
    })
}

/// The profile and its key are made as `account add` makes them; the one thing a test changes
/// is where its API is.
fn add_google_profile(scratch: &crate::accounts::test_support::Scratch, endpoint: &str) {
    let limits = json!({"plan": "metered", "dailyBudgetUsd": 5, "requestsPerDay": 10});
    let (made, _) = crate::accounts::test_support::call(
        scratch,
        "POST",
        "profiles",
        json!({ "name": "research", "provider": "google", "project": "research-aaa-111",
                "apiKey": "AIzaSyFAKE-key-0123456789", "limits": limits }),
    );
    made.unwrap();
    let registry = scratch.home.registry();
    let mut file: Value =
        serde_json::from_str(&std::fs::read_to_string(&registry).unwrap()).unwrap();
    file["profiles"]["research"]["endpoint"] = json!(endpoint);
    std::fs::write(&registry, file.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_google_profile_is_served_through_the_machine_and_its_counted_windows_move() {
    use crate::accounts::test_support::Scratch;
    use crate::router::machine::Machine;

    let (google, log) = gemini(models_then_text()).await;
    let (claude, _) = fake(anthropic_ok()).await;
    let scratch = Scratch::new();
    add_google_profile(&scratch, &google);
    let machine = Arc::new(Machine::new(
        scratch.home.clone(),
        scratch.env.clone(),
        PathBuf::from("/"),
    ));
    machine.refresh_google_models();
    let snapshot = machine.snapshot();
    let profile = &snapshot.google[0];
    assert_eq!(profile.identity, "google:research-aaa-111");
    assert_eq!(profile.billing, METERED);
    let mut ids: Vec<&str> = profile.models.iter().map(|(id, _)| id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["gemini-4-hydrogen", "gemini-4-neon"],
        "tiered models only"
    );
    assert!(
        snapshot.ranked[&Tier::T3].contains(&"research".to_owned())
            && snapshot.ranked[&Tier::T4].contains(&"research".to_owned()),
        "ranked for the tiers its models serve: {:?}",
        snapshot.ranked
    );
    assert!(
        !snapshot
            .ranked_anthropic(Tier::T3)
            .contains(&"research".to_owned())
    );
    let before = machine
        .accounts()
        .into_iter()
        .find(|a| a.name == "research")
        .unwrap();
    let daily = |windows: &[crate::providers::Window]| {
        windows.iter().find(|w| w.name == "daily").map(|w| w.pct)
    };
    assert_eq!(daily(&before.windows), Some(0.0));

    let mut router = Router::new(TOKEN.into(), &claude);
    router.home = Some(scratch.home.root().to_owned());
    router.logins = Arc::clone(&machine) as Arc<dyn Logins>;
    router.routing.lock().unwrap().snapshot = snapshot;
    expect_subagent(&router);
    let listener = server::bind(0, server::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::new(router)));

    let reply = send(&url, &turn(scratch.dir.path(), true, &[]), None).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["x-zclaude-target"],
        "google.research/research"
    );
    let _ = reply.text().await.unwrap();
    let sent = log
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.path != "/v1beta/models")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].headers["x-goog-api-key"], "AIzaSyFAKE-key-0123456789",
        "the key as the store holds it"
    );

    let after = machine
        .accounts()
        .into_iter()
        .find(|a| a.name == "research")
        .unwrap();
    assert_eq!(
        daily(&after.windows),
        Some(10.0),
        "1 of 10 requests today, counted from the ledger"
    );
    let spend = after
        .windows
        .iter()
        .find(|w| w.name == "dailySpend")
        .unwrap();
    let cost = prices::cost_usd("gemini-3-pro-preview", 800, 0, 52);
    assert!(
        (spend.pct - cost / 5.0 * 100.0).abs() < 1e-6,
        "{spend:?} vs {cost}"
    );
}
