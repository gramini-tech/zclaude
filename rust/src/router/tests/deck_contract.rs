//! A deck on another machine: it lists teams, reads them from a cursor, is cut off and reads on,
//! answers, steers and stops, with the machine's token and the public API and nothing else. What
//! works only for a page on the same machine fails here.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use serde_json::{Value, json};

use crate::harness::{Place, testkit};
use crate::link::{Links, keeper};
use crate::model::api::{Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::testkit::web_client;
use crate::model::testkit::{Answer, http_server};
use crate::native::tools::testkit::program;
use crate::router::control::{App, Control};
use crate::router::listen;
use crate::router::select::{LocalServer, Snapshot};
use crate::router::server::{self, Router};
use crate::router::sessions::Sessions;
use crate::router::sessions::testkit::on_threads;
use crate::session::block::{Block, say_all};
use crate::session::container::Room;
use crate::session::daemon::Daemon;
use crate::session::ids::OrderId;
use crate::session::journal::Journal;
use crate::session::order::{Refused, What};
use crate::session::pile::Piles;
use crate::session::wired::{Done, asked, outcome_of, packed};
use crate::session::worker::Dial;
use crate::terminal::kept::Terminals;
use crate::wire::made::{Look, NewChild, down, up};

pub const TOKEN: &str = "zcr_test-token-0123456789abcdef";

/// A machine with a daemon, a folder to work in, and a model that looks once and then is done.
pub struct Machine {
    pub dir: tempfile::TempDir,
    pub url: String,
    pub sessions: Arc<Sessions>,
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

pub fn reply(block: &Value, delta: &Value, stop: &str) -> String {
    sse(&[
        json!({"type":"message_start","message":{"id":"m","usage":{"input_tokens":3}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ])
}

pub fn model() -> String {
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

/// A folder with work in it, and the home of a daemon beside that.
fn place() -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("work")).unwrap();
    std::fs::write(dir.path().join("work/a.txt"), "x").unwrap();
    let home = Home::at(dir.path().join("cdeck"));
    (dir, home)
}

/// What a machine has that knows the model at `url` and no other.
fn only(url: String) -> Snapshot {
    Snapshot {
        local: vec![LocalServer {
            name: "here".into(),
            url,
            model: "m".into(),
            context_window: Some(100_000),
            tools: true,
            serves: crate::model::tiers::Tier::T1,
        }],
        ..Snapshot::default()
    }
}

/// Its terminals, whose first program is this one again. There are none in these tests on Windows.
#[cfg(unix)]
fn terminals(dir: &Path, url: &str, sessions: &Arc<Sessions>) -> Arc<Terminals> {
    use crate::terminal::testkit::{spawn_here, sudo_in};
    let spawn = spawn_here(url.to_owned(), sudo_in(dir));
    Terminals::new(
        TOKEN.into(),
        spawn,
        Box::new(|_| ()),
        sessions.told_by_terminals(),
    )
}

#[cfg(not(unix))]
fn terminals(_: &Path, url: &str, sessions: &Arc<Sessions>) -> Arc<Terminals> {
    let spawn = crate::terminal::kept::spawn_holder(url.to_owned(), "none".into());
    Terminals::new(
        TOKEN.into(),
        spawn,
        Box::new(|_| ()),
        sessions.told_by_terminals(),
    )
}

impl Machine {
    pub async fn new() -> Self {
        Self::with(model()).await
    }

    /// One whose model is at `model`.
    pub async fn with(model: String) -> Self {
        Self::linked(model, |_, _| None).await
    }

    /// One that has lines to others, as `links` keeps them for its home and port.
    pub async fn linked(
        model: String,
        links: impl FnOnce(&Home, u16) -> Option<Arc<Links>>,
    ) -> Self {
        let (dir, home) = place();
        let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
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
        let program = program(dir.path());
        let control = Arc::new(Control::with_app(Arc::new(areas), &home));
        let feed = Arc::clone(&control);
        let changed = move |event| feed.events.emit(event);
        let sessions = on_threads(home.clone(), url.clone(), env, program, TOKEN, changed);
        let mut router = Router::new(TOKEN.into(), "http://127.0.0.1:9");
        router.control = control;
        router.home = Some(home.root().to_owned());
        router.sessions = Some(Arc::clone(&sessions));
        router.terminals = Some(terminals(dir.path(), &url, &sessions));
        router.routing.lock().unwrap().snapshot = only(model);
        router.links = links(&home, url.rsplit(':').next().unwrap().parse().unwrap());
        let router = Arc::new(router);
        if let Some(links) = &router.links {
            tokio::spawn(keeper::keep(Arc::clone(links), Arc::clone(&router)));
        }
        tokio::spawn(server::serve(listener, Arc::clone(&router)));
        Self {
            dir,
            url,
            sessions,
            router,
            http: web_client(),
        }
    }

    pub fn router(&self) -> &Arc<Router> {
        &self.router
    }

    /// What it announces from now on, as a page that is open hears it.
    pub fn hears(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.router.control.events.subscribe()
    }

    pub fn work(&self) -> PathBuf {
        crate::model::spelling::real(self.dir.path().join("work")).unwrap()
    }

    pub fn request(&self, method: &str, path: &str, token: &str) -> reqwest::RequestBuilder {
        self.http
            .request(
                method.parse().unwrap(),
                format!("{}/__cdeck/api/{path}", self.url),
            )
            .bearer_auth(token)
    }

    pub async fn call(&self, method: &str, path: &str, token: &str, body: &Value) -> (u16, Value) {
        let mut request = self.request(method, path, token);
        if method == "POST" {
            request = request.json(body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    pub async fn open(&self, id: &str, harness: &str) {
        let body = json!({"id": id, "ground": {"is": "known", "project": self.work()}, "harness": harness});
        let (status, shown) = self.call("POST", "sessions", TOKEN, &body).await;
        assert_eq!(status, 200, "{shown}");
    }

    pub async fn order(&self, session: &str, id: &str, mut what: Value) -> (u16, Value) {
        what["id"] = id.into();
        what["at"] = "deck".into();
        self.call("POST", &format!("sessions/{session}/orders"), TOKEN, &what)
            .await
    }

    pub fn dial(&self, ticket: &str) -> Dial {
        Dial {
            daemon: self.url.clone(),
            ticket: ticket.into(),
            socket: None,
            place: Place::Headless,
            idle_ms: None,
        }
    }

    /// What the daemon says to the worker of `session`, whose place this takes.
    async fn asks(&self, session: &str, ticket: &str, what: up::Is) -> Option<down::Is> {
        let within = Duration::from_secs(15);
        self.asks_by(self.dial(ticket), session, what, within).await
    }

    async fn asks_by(
        &self,
        dial: Dial,
        session: &str,
        what: up::Is,
        within: Duration,
    ) -> Option<down::Is> {
        let home = Home::at(self.dir.path().join("cdeck"));
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let journal = loop {
            match Journal::resume(&home, &session.into()) {
                Ok(journal) => break Arc::new(journal),
                Err(error) => assert!(std::time::Instant::now() < until, "{error}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let (daemon, _orders) = Daemon::of(journal);
        let staying = tokio::spawn(daemon.clone().stay(dial));
        let id = match &what {
            up::Is::Order(order) => order.id.clone(),
            up::Is::Child(child) => child.id.clone(),
            up::Is::Look(look) => look.id.clone(),
            _ => panic!("nobody answers that"),
        };
        let mut asking = daemon.ask(id, what);
        let answer = tokio::time::timeout(within, asking.answer()).await;
        drop(asking);
        staying.abort();
        let _ = staying.await;
        answer.ok().flatten()
    }

    pub async fn say(&self, session: &str, id: &str, words: &str) -> u16 {
        self.order(
            session,
            id,
            json!({"do":"say","content":[{"kind":"text","text":words}]}),
        )
        .await
        .0
    }

    /// The events after `after`, until one meets `last`; then the line is cut.
    pub async fn read(
        &self,
        session: &str,
        after: u64,
        last: impl Fn(&Value) -> bool,
    ) -> Vec<Value> {
        self.read_at(&format!("sessions/{session}"), after, last)
            .await
    }

    /// The same of the session at `path`, which may be on another machine, and may be one that is
    /// only just being opened.
    pub async fn read_at(
        &self,
        path: &str,
        after: u64,
        last: impl Fn(&Value) -> bool,
    ) -> Vec<Value> {
        let reading = async {
            let path = format!("{path}/events?after={after}");
            let ask = async || self.request("GET", &path, TOKEN).send().await.unwrap();
            let mut reply = ask().await;
            while reply.status() == http::StatusCode::NOT_FOUND {
                tokio::time::sleep(Duration::from_millis(20)).await;
                reply = ask().await;
            }
            let mut body = reply.bytes_stream();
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

/// What became of an order that `lead` has for `child`.
async fn orders(
    machine: &Machine,
    lead: &str,
    ticket: &str,
    child: &str,
    what: &What,
) -> Result<Done, Refused> {
    let order = asked(&child.into(), &OrderId::fresh(), what);
    match machine.asks(lead, ticket, up::Is::Order(order)).await {
        Some(down::Is::Outcome(outcome)) => outcome_of(&outcome),
        other => panic!("{other:?}"),
    }
}

/// What is refused has no answer by then.
const SOON: Duration = Duration::from_secs(1);

fn look() -> up::Is {
    up::Is::Look(Look { id: "l".into() })
}

pub fn is(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |event| event["event"] == kind
}

pub fn kinds(events: &[Value]) -> Vec<&str> {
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
    let set = |values: Value| json!({"do": "set", "values": values});
    let (status, said) = machine
        .order("a", "o1", set(json!({"mode": "careless"})))
        .await;
    assert!(status == 400 && said.to_string().contains("Mode"), "{said}");
    let good = json!({"mode": "plan", "effort": "low", "tier": "T4"});
    assert_eq!(machine.order("a", "o2", set(good)).await.0, 200);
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
    assert_eq!(shown["opened"]["tier"], "T4");
    assert_eq!(shown["now"]["title"], "hang");
    let old = machine.read("a", 0, is("ended")).await;
    assert_eq!(old.last().unwrap()["how"], "stopped", "never two at work");
    // It goes on by itself, since the work was broken off.
    let new = machine.read("b", 0, is("ended")).await;
    assert_eq!(new.last().unwrap()["how"], "done", "{new:?}");
    let sets: Vec<&Value> = new.iter().filter(|e| e["event"] == "set").collect();
    assert!(
        sets.len() == 1 && sets[0]["values"] == json!({"mode": "plan", "effort": "low"}),
        "{sets:?}"
    );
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

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_goes_along_and_comes_in_one_place() {
    let machine = Machine::new().await;
    machine.open("a", "native").await;
    let home = Home::at(machine.dir.path().join("cdeck"));
    let due_ms = crate::native::wake::now_ms() + 600_000;
    let later = crate::session::event::Later {
        id: "w1".into(),
        due_ms,
        prompt: "look at the build".into(),
        check: None,
        every_ms: None,
        again: None,
    };
    let mut log = crate::session::log::Writer::resume(&home, &"a".into()).unwrap();
    log.append(crate::session::event::Body::Later(later))
        .unwrap();
    drop(log);
    let to = |id: &str, on: &str| json!({"id": id, "at": "deck", "harness": on});
    let body = to("b", "native");
    let (status, shown) = machine.call("POST", "sessions/a/move", TOKEN, &body).await;
    assert_eq!((status, &shown["now"]["wakes_ms"]), (200, &json!(due_ms)));
    let old = machine.read("a", 0, is("woke")).await;
    assert_eq!(old.last().unwrap()["result"], "dropped");
    // Where nothing wakes by itself it stays in sight.
    testkit::program(machine.dir.path(), &machine.work(), "c");
    let body = to("c", "claude-code");
    let (status, shown) = machine.call("POST", "sessions/b/move", TOKEN, &body).await;
    assert_eq!((status, &shown["now"]["wakes_ms"]), (200, &Value::Null));
    assert_eq!(shown["now"]["item"], "Left for later: look at the build");
}

/// A model that has a child look, and says what it heard.
fn leading_model() -> String {
    let (url, _) = http_server(|request| {
        let has = |text: &str| request.body.contains(text);
        let words = |text: &str| {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":text}),
                "end_turn",
            )
        };
        let call = |name: &str, input: &Value| {
            reply(
                &json!({"type":"tool_use","id":"c1","name":name,"input":{}}),
                &json!({"type":"input_json_delta","partial_json":input.to_string()}),
                "tool_use",
            )
        };
        let is_lead = has("have it looked at");
        let text = if is_lead && has("has answered") {
            words("One file, it says.")
        } else if is_lead && has("tool_result") {
            words("I wait for it.")
        } else if is_lead {
            let start = json!({"start": {"outcome": "known", "evidence": "a list", "brief": "List it.",
                "kind": "exploration", "check": "true", "paths": []}});
            call("task", &start)
        } else if has("tool_result") {
            words("It holds a file.")
        } else {
            call("look", &json!({"ops":[{"list":{"path":"."}}]}))
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_is_a_session_of_its_own_and_answers_its_parent_once() {
    let machine = Machine::with(leading_model()).await;
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "have it looked at").await, 200);
    let events = machine.read("a", 0, is("ended")).await;
    let said: Vec<&Value> = events.iter().filter(|e| e["event"] == "said").collect();
    let [_, answer] = &*said else {
        panic!("{said:?}")
    };
    let child = answer["by"]["session"].as_str().unwrap();
    let words = answer["content"].to_string();
    assert!(
        words.contains("no change to a file; no command; its check `true` passed"),
        "{words}"
    );
    assert!(words.contains("It holds a file."), "{words}");
    // The router chose its model, and has the end of its check on record for the next one.
    let started = events.iter().find(|e| e["event"] == "ran").unwrap();
    let started = started["shown"].to_string();
    assert!(
        started.contains("at T3 (exploration work), and up to T2 if"),
        "{started}"
    );
    let home = crate::model::paths::Home::at(machine.dir.path().join("cdeck"));
    let outcomes = crate::router::placing::outcomes(&home);
    let [outcome] = &*outcomes else {
        panic!("{outcomes:?}")
    };
    assert_eq!(
        (outcome.role.as_str(), &*outcome.tries),
        ("researcher", &[("T3".to_owned(), true)][..])
    );
    let seq = events.last().unwrap()["seq"].as_u64().unwrap();
    // It is a team's member on the deck, with its parent's folder and its brief first.
    let (_, shown) = machine
        .call("GET", &format!("sessions/{child}"), TOKEN, &Value::Null)
        .await;
    let opened = &shown["opened"];
    assert_eq!(
        (&opened["parent"], &opened["root"]),
        (&json!("a"), &json!("a"))
    );
    assert_eq!(
        (&opened["tier"], &opened["harness"]),
        (&json!("T3"), &json!("native"))
    );
    // Each request is filed under the session that asked, by the ticket it came with.
    let rows = crate::router::ledger::since(&machine.dir.path().join("cdeck"), 0, |_| true);
    let teams: BTreeSet<&str> = rows.iter().filter_map(|r| r["team"].as_str()).collect();
    assert_eq!(teams, BTreeSet::from(["a", child]), "{rows:?}");
    let theirs = machine.read(child, 0, is("ended")).await;
    assert_eq!(theirs[1]["key"], "brief");
    // It leads nobody, and only its own parent leads it.
    let start = json!({"id": "s-9", "tier": "T4", "set": {}, "brief": theirs[1]["value"]});
    let ticket = machine.sessions.ticket(&child.into());
    let new = up::Is::Child(NewChild {
        id: "n".into(),
        brief: packed(&start),
    });
    let Some(down::Is::Started(started)) = machine.asks(child, &ticket, new).await else {
        panic!("no answer")
    };
    assert!(started.refused.is_some(), "{started:?}");
    machine.open("b", "native").await;
    let ticket = machine.sessions.ticket(&"b".into());
    let refused = orders(&machine, "b", &ticket, child, &What::Stop).await;
    assert!(refused.unwrap_err().to_string().contains("no child"));
    // A surface cannot pass a session off as a child.
    let body = json!({"id": "c", "ground": {"is": "known", "project": machine.work()}, "parent": "a", "born": ["a", {}]});
    let (_, shown) = machine.call("POST", "sessions", TOKEN, &body).await;
    assert_eq!(shown["opened"]["parent"], Value::Null);
    // The person asks the child itself. That is not the parent's to hear, now or as it ends.
    let last = theirs.last().unwrap()["seq"].as_u64().unwrap();
    assert_eq!(machine.say(child, "q", "and you?").await, 200);
    machine.read(child, last, is("ended")).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (_, shown) = machine.call("GET", "sessions/a", TOKEN, &Value::Null).await;
    assert_eq!(shown["now"]["seq"].as_u64(), Some(seq), "{shown}");
    // What both have used is in the parent's own report, without a request to a model.
    let count = |id: &str| rows.iter().filter(|row| row["team"] == id).count();
    let requests = count("a") + count(child) + 1;
    assert_eq!(machine.say("a", "u", "/usage").await, 200);
    let shown = machine.read("a", seq, is("shown")).await;
    let shown: Vec<Block> =
        serde_json::from_value(shown.last().unwrap()["blocks"].clone()).unwrap();
    let shown = say_all(&shown);
    assert!(shown.contains(&format!("requests: {requests}")), "{shown}");
    assert!(shown.contains("exploration"), "{shown}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_lead_commands_is_done_by_the_childs_process_and_costs_no_request() {
    let machine = Machine::with(leading_model()).await;
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "have it looked at").await, 200);
    let events = machine.read("a", 0, is("ended")).await;
    let by = events
        .iter()
        .rev()
        .find_map(|e| e["by"]["session"].as_str());
    let child = by.unwrap();
    let folder = machine.dir.path().join("cdeck");
    let requests = || crate::router::ledger::since(&folder, 0, |_| true).len();
    let before = requests();
    let run = What::Run {
        command: "ls && echo $((20 + 3))".into(),
    };
    let set = What::Set {
        values: [("effort".to_owned(), json!("low"))].into(),
    };
    let fold = What::Compact {
        keep: "There is one file.".into(),
    };
    let ticket = machine.sessions.ticket(&"a".into());
    for (what, shows) in [(run, "a.txt\n23"), (set, ""), (fold, "")] {
        let shown = orders(&machine, "a", &ticket, child, &what).await.unwrap();
        assert!(say_all(&shown.shown).contains(shows), "{shown:?}");
    }
    let theirs = machine.read(child, 0, is("folded")).await;
    assert_eq!(theirs.last().unwrap()["summary"], "There is one file.");
    assert_eq!(requests(), before);
}

/// A lead whose child asks which clock to use, and that settles it itself.
fn asked_model(stops: &'static str) -> String {
    let (url, _) = http_server(move |request| {
        let has = |text: &str| request.body.contains(text);
        let words = |text: &str| {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":text}),
                "end_turn",
            )
        };
        let call = |id: &str, name: &str, input: &Value| {
            reply(
                &json!({"type":"tool_use","id":id,"name":name,"input":{}}),
                &json!({"type":"input_json_delta","partial_json":input.to_string()}),
                "tool_use",
            )
        };
        let is_lead = has("have it looked at");
        let text = if is_lead && has("has answered") {
            words("It is known.")
        } else if is_lead && has("goes on.") {
            words("I wait for the rest.")
        } else if is_lead && has("asks, and waits for the answer") {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let said = body.to_string().replace('\\', "");
            let (_, rest) = said.split_once("\"question\": \"").unwrap();
            let question = rest.split('"').next().unwrap();
            let answer = json!({"answer": {"question": question, "text": "utc"}});
            call("c2", "task", &answer)
        } else if is_lead && has("tool_result") {
            words("I wait for it.")
        } else if is_lead {
            let start = json!({"start": {"outcome": "known", "evidence": "a list", "brief": "Find the clock.",
                "tier": "T4", "kind": "exploration", "paths": []}});
            call("c1", "task", &start)
        } else if has("My answer is: local") {
            words("Then it is the local one.")
        } else if has("tool_result") {
            words("The clock is settled.")
        } else {
            let question = json!({"question": "Which clock?", "options": ["UTC", "local"],
                "recommended": "local", "undoable": false, "stops": stops});
            call("c3", "ask", &question)
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_child_asks_its_parent_can_answer_and_the_child_goes_on() {
    let machine = Machine::with(asked_model("all")).await;
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "have it looked at").await, 200);
    let has_answered = |event: &Value| {
        event["event"] == "said" && event["content"].to_string().contains("has answered")
    };
    let events = machine.read("a", 0, has_answered).await;
    let said: Vec<&Value> = events.iter().filter(|e| e["event"] == "said").collect();
    let [_, question, answer] = &*said else {
        panic!("{said:?}")
    };
    let child = question["by"]["session"].as_str().unwrap();
    assert_eq!(answer["by"]["session"], child);
    let theirs = machine.read(child, 0, is("ended")).await;
    let find = |kind: &str| {
        let found = theirs.iter().find(|e| e["event"] == kind);
        found.unwrap_or_else(|| panic!("no {kind} in {theirs:#?}"))
    };
    // The same ask is the user's to answer too, and the first answer counts.
    let ask = find("asked")["id"].as_str().unwrap();
    assert_eq!(question["id"], format!("{child}?{ask}"));
    assert_eq!(find("answered")["by"]["session"], "a");
    assert_eq!(find("answered")["value"], json!({"answer": "UTC"}));
    let heard = theirs.iter().filter(|e| e["event"] == "ran");
    let heard: Vec<String> = heard.map(Value::to_string).collect();
    assert!(
        heard[0].contains("The session that started you answered: UTC"),
        "{heard:?}"
    );
    // It is settled, and nobody but the parent could have.
    let ticket = machine.sessions.ticket(&"a".into());
    let late = What::Answer {
        ask: ask.into(),
        value: json!("local"),
    };
    let why = orders(&machine, "a", &ticket, child, &late).await;
    let why = why.unwrap_err().to_string();
    assert!(why.contains("already"), "{why}");
    // What each request was for is on its line, by which the work finds its account.
    let rows = crate::router::ledger::since(&machine.dir.path().join("cdeck"), 0, |_| true);
    let kinds = rows
        .iter()
        .map(|r| (r["team"].as_str(), r["agent"].as_str()));
    let kinds: BTreeSet<_> = kinds.collect();
    let kinds: Vec<_> = kinds.into_iter().collect();
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    assert!(kinds.contains(&(Some("a"), None)), "{kinds:?}");
    assert!(
        kinds.contains(&(Some(child), Some("exploration"))),
        "{kinds:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_child_does_once_its_question_is_answered_reaches_its_parent_too() {
    let machine = Machine::with(asked_model("the report")).await;
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "have it looked at").await, 200);
    let has = |words: &'static str| {
        move |event: &Value| {
            event["event"] == "said" && event["content"].to_string().contains(words)
        }
    };
    let events = machine.read("a", 0, has("has answered")).await;
    let last = events.last().unwrap();
    let words = last["content"].to_string();
    assert!(words.contains("It still asks: Which clock?"), "{words}");
    let child = last["by"]["session"].as_str().unwrap();
    // The child has ended its turn, and it is the user who answers.
    let asked = machine.read(child, 0, is("asked")).await;
    let answer =
        json!({"do": "answer", "ask": asked.last().unwrap()["id"], "value": {"answer": "local"}});
    let (status, why) = machine.order(child, "o", answer).await;
    assert_eq!(status, 200, "{why}");
    let seq = last["seq"].as_u64().unwrap();
    let events = machine.read("a", seq, has("has answered")).await;
    let words = events.last().unwrap()["content"].to_string();
    assert!(words.contains("Then it is the local one."), "{words}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_projects_box_is_where_its_sessions_work_and_what_comes_of_them() {
    let machine = Machine::with(leading_model()).await;
    let says = |image: &str, gpu: bool| {
        let folder = machine.work().join(".cdeck");
        std::fs::create_dir_all(&folder).unwrap();
        let text = format!("[box]\nimage = {image:?}\ngpu = {gpu}\n");
        std::fs::write(folder.join("project.toml"), text).unwrap();
    };
    says("first", false);
    let home = Home::at(machine.dir.path().join("cdeck"));
    let room = |id: &str| Room::read(&home, &id.into()).map(|room| room.image);
    let whole = |id: &str| json!(Room::read(&home, &id.into()));
    machine.open("a", "native").await;
    let body = json!({"id": "b", "ground": {"is": "known", "project": machine.work()}, "harness": "native", "image": "none"});
    let (_, shown) = machine.call("POST", "sessions", TOKEN, &body).await;
    assert_eq!((&shown["opened"]["image"], room("b")), (&Value::Null, None));
    // What the project says from now on is for the sessions that start from now on.
    says("second", true);
    for (lead, image) in [("a", Some("first")), ("b", None)] {
        assert_eq!(room(lead).as_deref(), image);
        assert_eq!(machine.say(lead, "p", "have it looked at").await, 200);
        let events = machine.read(lead, 0, is("ended")).await;
        let mut by = events.iter().filter_map(|e| e["by"]["session"].as_str());
        let child = by.next().unwrap();
        assert_eq!(room(child).as_deref(), image, "the child of {lead}");
        assert_eq!(whole(child), whole(lead), "with what it was given");
        let path = format!("sessions/{child}");
        let (_, shown) = machine.call("GET", &path, TOKEN, &Value::Null).await;
        assert_eq!(shown["opened"]["image"].as_str(), image);
    }
    let body = json!({"id": "c", "at": "deck", "tier": "T4", "harness": "native"});
    let (status, shown) = machine.call("POST", "sessions/a/move", TOKEN, &body).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(room("c").as_deref(), Some("first"));
    let (status, gone) = machine
        .call("DELETE", "sessions/c", TOKEN, &Value::Null)
        .await;
    assert_eq!((status, room("c")), (200, None), "{gone}");
    machine.open("d", "native").await;
    assert_eq!(room("d").as_deref(), Some("second"));
    // A name that podman would read as an option opens nothing.
    says("--privileged", true);
    let body = json!({"id": "e", "ground": {"is": "known", "project": machine.work()}, "harness": "native"});
    let (status, said) = machine.call("POST", "sessions", TOKEN, &body).await;
    assert!(
        status == 400 && said.to_string().contains("privileged"),
        "{said}"
    );
    assert_eq!(room("e"), None);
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
        socket: Some(socket.clone()),
        ..crate::harness::Models::default()
    };
    let asks = |token: String| {
        let url = format!("{}/__cdeck/api/sessions/s/places", machine.url);
        let request = way.client().get(url).bearer_auth(token);
        async move { request.send().await }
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
    let dial = Dial {
        socket: Some(socket),
        ..machine.dial(&ticket)
    };
    let look = machine.asks_by(dial, "s", look(), SOON).await;
    assert!(matches!(look, Some(down::Is::Children(_))), "{look:?}");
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
        ("GET", "sessions/other/places"),
        ("POST", "sessions/other/code"),
        ("GET", "status"),
        ("GET", "accounts"),
        ("GET", "stats"),
        ("GET", "stats?session=other"),
        ("GET", "stats?session=mine&session=other"),
        ("DELETE", "stats?session=mine"),
    ];
    for (method, path) in refused {
        let (status, body) = machine.call(method, path, &ticket, &json!({})).await;
        assert!(
            (401..=404).contains(&status),
            "{method} {path}: {status} {body}"
        );
    }
    let (status, _) = machine
        .call("GET", "sessions/mine/places", &ticket, &Value::Null)
        .await;
    assert_eq!(status, 200);
    let (status, used) = machine
        .call("GET", "stats?session=mine", &ticket, &Value::Null)
        .await;
    assert_eq!(status, 200, "{used}");
    let forged = ticket.replace("mine", "other");
    let (status, _) = machine
        .call("GET", "sessions/other/places", &forged, &Value::Null)
        .await;
    assert!(
        (401..=403).contains(&status),
        "a ticket is good for the name it was made for"
    );
    for (token, is_heard) in [(&*ticket, true), (&*forged, false), (TOKEN, false)] {
        let heard = machine.asks_by(machine.dial(token), "mine", look(), SOON);
        let heard = heard.await;
        assert_eq!(heard.is_some(), is_heard);
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_is_removed_with_its_children_and_never_while_it_works() {
    let machine = Machine::new().await;
    testkit::program(machine.dir.path(), &machine.work(), "t3");
    machine.open("t3", "claude-code").await;
    assert_eq!(machine.say("t3", "p1", "hang").await, 200);
    machine.read("t3", 0, is("replied")).await;
    let remove = async |machine: &Machine, id: &str| {
        let path = format!("sessions/{id}");
        machine.call("DELETE", &path, TOKEN, &Value::Null).await
    };
    let (status, why) = remove(&machine, "t3").await;
    assert_eq!(
        (status, &why["error"]),
        (409, &json!("The session is at work."))
    );
    assert_eq!(machine.order("t3", "s1", json!({"do":"stop"})).await.0, 200);
    machine.read("t3", 0, is("ended")).await;
    let ticket = machine.sessions.ticket(&"t3".into());
    let (status, _) = machine
        .call("DELETE", "sessions/t3", &ticket, &Value::Null)
        .await;
    assert!(
        status == 401 || status == 403,
        "no worker removes: {status}"
    );
    let (status, gone) = remove(&machine, "t3").await;
    assert_eq!((status, &gone["removed"]), (200, &json!(["t3"])), "{gone}");
    assert!(!machine.dir.path().join("cdeck/sessions/t3").exists());
    assert!(machine.work().join("a.txt").exists());
    assert_eq!(remove(&machine, "t3").await.0, 404);

    let machine = Machine::with(leading_model()).await;
    machine.open("a", "native").await;
    assert_eq!(machine.say("a", "p", "have it looked at").await, 200);
    machine.read("a", 0, is("ended")).await;
    let (status, gone) = remove(&machine, "a").await;
    assert_eq!(status, 200, "{gone}");
    assert_eq!(gone["removed"].as_array().unwrap().len(), 2, "{gone}");
    let left = std::fs::read_dir(machine.dir.path().join("cdeck/sessions")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_output_comes_whole_or_by_its_range() {
    let machine = Machine::new().await;
    machine.open("p", "native").await;
    let folder = machine.dir.path().join("cdeck/sessions/p");
    let (pile, mut file) = Piles::of(&folder).grow().unwrap();
    let all: Vec<u8> = (0..3_000_000_u32).map(|n| n.to_le_bytes()[0]).collect();
    std::io::Write::write_all(&mut file, &all).unwrap();
    let path = format!("sessions/p/piles/{pile}");
    let whole = machine.request("GET", &path, TOKEN).send().await.unwrap();
    assert_eq!(whole.status(), 200);
    assert_eq!(whole.content_length(), Some(3_000_000));
    assert_eq!(whole.headers()["content-type"], "application/octet-stream");
    assert_eq!(whole.bytes().await.unwrap(), all);
    let some = machine
        .request("GET", &path, TOKEN)
        .header("range", "bytes=-5");
    let some = some.send().await.unwrap();
    assert_eq!(some.status(), 206);
    assert_eq!(
        some.headers()["content-range"],
        "bytes 2999995-2999999/3000000"
    );
    assert_eq!(some.bytes().await.unwrap(), all[2_999_995..]);
    // A file that is given to the person: a page that is locked in, or a file of its name.
    let head = async |query: &str| {
        let asked = machine.request("GET", &format!("{path}?{query}"), TOKEN);
        asked.send().await.unwrap().headers().clone()
    };
    let page = head("page").await;
    assert_eq!(page["content-type"], "text/html; charset=utf-8");
    let policy = page["content-security-policy"].to_str().unwrap();
    assert!(policy.starts_with("sandbox allow-scripts"), "{policy}");
    let saved = head("save=a.csv").await;
    assert_eq!(saved["content-type"], "application/octet-stream");
    assert_eq!(
        saved["content-disposition"],
        "attachment; filename*=UTF-8''a.csv"
    );
    let (status, why) = machine
        .call("GET", "sessions/p/piles/9", TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 404, "{why}");
}
