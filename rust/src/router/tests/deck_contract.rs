//! A deck on another machine: it lists teams, reads them from a cursor, is cut off and reads on,
//! answers, steers and stops, with the machine's token and the public API and nothing else. What
//! works only for a page on the same machine fails here.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use serde_json::{Value, json};

use crate::harness::{Place, testkit};
use crate::model::api::{Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::testkit::{Answer, http_server};
use crate::router::control::{App, Control};
use crate::router::select::{LocalServer, Snapshot};
use crate::router::server::{self, Router};
use crate::router::sessions::Sessions;
use crate::session::worker::{self, Dial};

const TOKEN: &str = "zcr_test-token-0123456789abcdef";

/// A machine with a daemon, a folder to work in, and a model that looks once and then is done.
struct Machine {
    dir: tempfile::TempDir,
    url: String,
    sessions: Arc<Sessions>,
    router: Arc<Router>,
    http: reqwest::Client,
}

fn sse(events: &[Value]) -> String {
    use std::fmt::Write as _;
    events.iter().fold(String::new(), |mut out, event| {
        let _ = write!(
            out,
            "event: {}\ndata: {event}\n\n",
            event["type"].as_str().unwrap()
        );
        out
    })
}

fn reply(block: &Value, delta: &Value, stop: &str) -> String {
    sse(&[
        json!({"type":"message_start","message":{"id":"m","usage":{"input_tokens":3}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ])
}

fn model() -> String {
    let (url, _) = http_server(|request| {
        let text = if request.body.contains("tool_result") {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":"It holds a file."}),
                "end_turn",
            )
        } else {
            let input = json!({"ops":[{"list":{"path":"."}}]}).to_string();
            reply(
                &json!({"type":"tool_use","id":"c1","name":"look","input":{}}),
                &json!({"type":"input_json_delta","partial_json":input}),
                "tool_use",
            )
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

/// The areas' answers, as the daemon gives them.
struct Areas {
    home: Home,
    env: Env,
}

impl App for Areas {
    fn overview(&self) -> Value {
        json!({})
    }

    fn call(&self, call: &Call, emit: &(dyn Fn(Value) + Send + Sync)) -> Option<Reply> {
        let ctx = Ctx {
            home: &self.home,
            env: &self.env,
            emit,
        };
        crate::answer(&ctx, call)
    }
}

impl Machine {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        std::fs::write(dir.path().join("work/a.txt"), "x").unwrap();
        let home = Home::at(dir.path().join("cdeck"));
        let listener = server::bind(0, server::Listen::Local).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (daemon, at, person) = (url.clone(), home.clone(), dir.path().to_owned());
        // A worker as the daemon starts one, but on a thread.
        let spawn = move |id: &crate::session::ids::SessionId, dial: &Dial| {
            let dial = Dial {
                daemon: daemon.clone(),
                idle_ms: Some(300),
                ..dial.clone()
            };
            let env = Env::from_pairs([("HOME", person.to_str().unwrap())]);
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?
                .block_on(worker::work(&at, id, env, dial, person.join("fake"), None))
                .map_err(std::io::Error::other)
        };
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            (
                "CDECK_CLAUDE_BIN",
                dir.path().join("fake").to_str().unwrap(),
            ),
        ]);
        let areas = Areas {
            home: home.clone(),
            env: Env::from_pairs([]),
        };
        let sessions = Arc::new(Sessions::new(
            home,
            env,
            TOKEN.into(),
            Box::new(spawn),
            Box::new(|_| {}),
        ));
        let mut router = Router::new(TOKEN.into(), "http://127.0.0.1:9");
        router.control = Arc::new(Control::with_app(Arc::new(areas)));
        router.home = Some(dir.path().join("cdeck"));
        router.sessions = Some(Arc::clone(&sessions));
        router.routing.lock().unwrap().snapshot = Snapshot {
            local: vec![LocalServer {
                name: "here".into(),
                url: model(),
                model: "m".into(),
                context_window: Some(100_000),
                tools: true,
                serves: crate::model::tiers::Tier::T1,
            }],
            ..Snapshot::default()
        };
        let router = Arc::new(router);
        tokio::spawn(server::serve(listener, Arc::clone(&router)));
        Self {
            dir,
            url,
            sessions,
            router,
            http: reqwest::Client::new(),
        }
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work").canonicalize().unwrap()
    }

    fn request(&self, method: &str, path: &str, token: &str) -> reqwest::RequestBuilder {
        self.http
            .request(
                method.parse().unwrap(),
                format!("{}/__cdeck/api/{path}", self.url),
            )
            .bearer_auth(token)
    }

    async fn call(&self, method: &str, path: &str, token: &str, body: &Value) -> (u16, Value) {
        let mut request = self.request(method, path, token);
        if method == "POST" {
            request = request.json(body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn open(&self, id: &str, harness: &str) {
        let body = json!({"id": id, "cwd": self.work(), "harness": harness});
        let (status, shown) = self.call("POST", "sessions", TOKEN, &body).await;
        assert_eq!(status, 200, "{shown}");
    }

    async fn order(&self, session: &str, id: &str, mut what: Value) -> (u16, Value) {
        what["id"] = id.into();
        what["at"] = "deck".into();
        self.call("POST", &format!("sessions/{session}/orders"), TOKEN, &what)
            .await
    }

    async fn say(&self, session: &str, id: &str, words: &str) -> u16 {
        self.order(
            session,
            id,
            json!({"do":"say","content":[{"kind":"text","text":words}]}),
        )
        .await
        .0
    }

    /// The events after `after`, until one meets `last`; then the line is cut.
    async fn read(&self, session: &str, after: u64, last: impl Fn(&Value) -> bool) -> Vec<Value> {
        let reading = async {
            let path = format!("sessions/{session}/events?after={after}");
            let mut body = self
                .request("GET", &path, TOKEN)
                .send()
                .await
                .unwrap()
                .bytes_stream();
            let (mut text, mut events) = (String::new(), Vec::new());
            while let Some(piece) = body.next().await {
                text.push_str(std::str::from_utf8(&piece.unwrap()).unwrap());
                while let Some(end) = text.find("\n\n") {
                    let frame: String = text.drain(..end + 2).collect();
                    let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data: ")) else {
                        continue;
                    };
                    let event: Value = serde_json::from_str(data).unwrap();
                    if event.get("seq").is_none() {
                        continue;
                    }
                    let is_last = last(&event);
                    events.push(event);
                    if is_last {
                        return events;
                    }
                }
            }
            panic!("the stream ended: {events:?}")
        };
        tokio::time::timeout(Duration::from_secs(20), reading)
            .await
            .expect("it comes in time")
    }
}

fn is(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |event| event["event"] == kind
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deck_that_is_cut_off_anywhere_reads_on_and_ends_with_the_same_view() {
    let machine = Machine::new().await;
    machine.open("t1", "native").await;
    machine.open("t1", "native").await;
    assert_eq!(machine.say("t1", "p1", "What is here?").await, 200);
    assert_eq!(
        machine.say("t1", "p1", "What is here?").await,
        200,
        "sent again, said once"
    );
    let whole = machine.read("t1", 0, is("ended")).await;
    let seen = kinds(&whole);
    assert_eq!(seen.iter().filter(|k| **k == "said").count(), 1, "{seen:?}");
    assert_eq!(seen.iter().filter(|k| **k == "opened").count(), 1);
    assert!(
        seen.contains(&"ran") && whole.last().unwrap()["how"] == "done",
        "{whole:?}"
    );
    let seqs: Vec<u64> = whole.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert_eq!(
        seqs,
        (1..=whole.len() as u64).collect::<Vec<_>>(),
        "numbered without a gap"
    );
    for cut in 1..whole.len() {
        let mut view = machine.read("t1", 0, |e| e["seq"] == cut as u64).await;
        view.extend(machine.read("t1", cut as u64, is("ended")).await);
        assert_eq!(view, whole, "cut after {cut}");
    }
    let (_, list) = machine.call("GET", "sessions", TOKEN, &Value::Null).await;
    let team = &list["teams"][0];
    assert_eq!(
        (&team["opened"]["id"], &team["now"]["title"]),
        (&json!("t1"), &json!("What is here?"))
    );
    assert_eq!(team["now"]["state"], "idle");
    assert_eq!(
        machine.say("t1", "p2", "Again").await,
        200,
        "also after its worker was idle"
    );
    let next = machine.read("t1", whole.len() as u64, is("ended")).await;
    assert_eq!(next.last().unwrap()["said"], json!(["p2"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_answer_wins_whoever_gives_it_and_a_turn_can_be_stopped() {
    let machine = Machine::new().await;
    testkit::program(machine.dir.path(), &machine.work(), "t2");
    machine.open("t2", "claude-code").await;
    assert_eq!(machine.say("t2", "p1", "list").await, 200);
    let events = machine.read("t2", 0, is("asked")).await;
    let ask = events.last().unwrap()["id"].clone();
    let (_, shown) = machine
        .call("GET", "sessions/t2", TOKEN, &Value::Null)
        .await;
    assert_eq!(
        (&shown["now"]["state"], &shown["now"]["asks"][0]["id"]),
        (&json!("waiting"), &ask)
    );
    let wrong = machine
        .order("t2", "a0", json!({"do":"answer","ask":ask,"value":"sure"}))
        .await;
    assert_eq!(wrong.0, 400, "only a grant allows: {wrong:?}");
    let answer = json!({"do":"answer","ask":ask,"value":{"allow":0}});
    let (one, two) = tokio::join!(
        machine.order("t2", "a1", answer.clone()),
        machine.order("t2", "a2", answer.clone()),
    );
    assert_eq!(
        BTreeSet::from([one.0, two.0]),
        BTreeSet::from([200, 409]),
        "{one:?} {two:?}"
    );
    let rest = machine.read("t2", 0, is("ended")).await;
    assert_eq!(kinds(&rest).iter().filter(|k| **k == "answered").count(), 1);
    assert_eq!(rest.last().unwrap()["how"], "done");

    assert_eq!(machine.say("t2", "p2", "hang").await, 200);
    let after = rest.len() as u64;
    machine.read("t2", after, is("replied")).await;
    assert_eq!(machine.order("t2", "s1", json!({"do":"stop"})).await.0, 200);
    let end = machine.read("t2", after, is("ended")).await;
    assert_eq!(end.last().unwrap()["how"], "stopped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_moves_to_another_harness_and_back_with_every_word_that_was_said() {
    let machine = Machine::new().await;
    let program = |session| testkit::program(machine.dir.path(), &machine.work(), session);
    program("a");
    machine.open("a", "claude-code").await;
    assert_eq!(machine.say("a", "p1", "hang").await, 200);
    machine.read("a", 0, is("replied")).await;
    let to = |id: &str, on: &str| json!({"id": id, "at": "deck", "harness": on});
    for (body, why) in [
        (to("b", "nobody"), "harness"),
        (json!({"id": "b", "profile": "nobody"}), "account"),
        (to("a", "native"), "itself"),
    ] {
        let (status, said) = machine.call("POST", "sessions/a/move", TOKEN, &body).await;
        assert!(status == 400 && said.to_string().contains(why), "{said}");
    }
    let body = to("b", "native");
    let (status, shown) = machine.call("POST", "sessions/a/move", TOKEN, &body).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["opened"]["moved_from"], "a");
    assert_eq!(shown["now"]["title"], "hang");
    let old = machine.read("a", 0, is("ended")).await;
    assert_eq!(old.last().unwrap()["how"], "stopped", "never two at work");
    // It goes on by itself, since the work was broken off.
    let new = machine.read("b", 0, is("ended")).await;
    assert_eq!(new.last().unwrap()["how"], "done", "{new:?}");
    let told = new.iter().filter(|e| e["event"] == "told");
    let told: String = told.map(Value::to_string).collect();
    assert!(
        told.contains("1. hang") && told.contains("It called Bash"),
        "{told}"
    );
    let dir = machine.dir.path().join("cdeck/sessions/b");
    while crate::session::log::is_live(&dir) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let written = || std::fs::read_to_string(dir.join("log.jsonl")).unwrap();
    let before = written();
    let (status, _) = machine.call("POST", "sessions/a/move", TOKEN, &body).await;
    assert_eq!((status, written()), (200, before), "sent again, moved once");

    program("c");
    let back = to("c", "claude-code");
    let (status, shown) = machine.call("POST", "sessions/b/move", TOKEN, &back).await;
    assert_eq!(
        (status, &shown["now"]["state"]),
        (200, &json!("idle")),
        "{shown}"
    );
    assert_eq!(machine.say("c", "p2", "and now this").await, 200);
    machine.read("c", 0, is("asked")).await;
    let heard = std::fs::read_to_string(machine.dir.path().join("heard")).unwrap();
    let last = heard.lines().last().unwrap();
    for part in ["1. hang", "It holds a file.", "and now this"] {
        assert!(last.contains(part), "{part}: {last}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_without_a_network_reaches_the_daemon_by_its_socket() {
    let machine = Machine::new().await;
    machine.open("s", "native").await;
    let socket = machine.dir.path().join("run/r.sock");
    // As one that a daemon before this left behind.
    std::fs::create_dir(socket.parent().unwrap()).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let router = Arc::clone(&machine.router);
    let at = socket.clone();
    tokio::spawn(async move { server::serve_workers(&at, router).await });
    let way = crate::harness::Models {
        socket: Some(socket),
        ..crate::harness::Models::default()
    };
    let asks = |token: String| {
        let url = format!("{}/__cdeck/api/sessions/s/feed", machine.url);
        let request = way.client().post(url).bearer_auth(token);
        async move { request.json(&json!({"seq": 1})).send().await }
    };
    let ticket = machine.sessions.ticket(&"s".into());
    let mut answer = asks(ticket.clone()).await;
    for _ in 0..400 {
        if answer.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        answer = asks(ticket.clone()).await;
    }
    assert_eq!(answer.unwrap().status(), 200);
    assert_eq!(asks(TOKEN.into()).await.unwrap().status(), 403);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workers_ticket_opens_its_own_session_and_nothing_else() {
    let machine = Machine::new().await;
    machine.open("mine", "native").await;
    machine.open("other", "native").await;
    let ticket = machine.sessions.ticket(&"mine".into());
    let refused = [
        ("GET", "sessions"),
        ("GET", "harnesses"),
        ("GET", "sessions/mine"),
        ("GET", "sessions/other/events"),
        ("POST", "sessions"),
        ("POST", "sessions/other/orders"),
        ("POST", "sessions/other/work"),
        ("POST", "sessions/other/feed"),
        ("GET", "status"),
        ("GET", "accounts"),
    ];
    for (method, path) in refused {
        let (status, body) = machine.call(method, path, &ticket, &json!({})).await;
        assert!(
            (401..=404).contains(&status),
            "{method} {path}: {status} {body}"
        );
    }
    let (status, _) = machine
        .call("POST", "sessions/mine/feed", &ticket, &json!({"seq":1}))
        .await;
    assert_eq!(status, 200);
    let forged = ticket.replace("mine", "other");
    let (status, _) = machine
        .call("POST", "sessions/other/feed", &forged, &json!({"seq":9}))
        .await;
    assert!(
        (401..=403).contains(&status),
        "a ticket is good for the name it was made for"
    );
    let place = machine
        .call("GET", "harnesses", TOKEN, &Value::Null)
        .await
        .1;
    assert!(
        place["harnesses"].as_array().unwrap().len() >= 2,
        "{place} {:?}",
        Place::Headless
    );
}
