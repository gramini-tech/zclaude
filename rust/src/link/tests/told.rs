//! What the browser deck is told. The page's own tests make its state out of
//! these records, so an answer that changes here is seen to fit there.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::browser::{Post as Relay, deck_with, key_of, own, tries};
use super::machines::Joined;
use crate::afar::noise::Pair;
use crate::afar::testkit::Browser;
use crate::agui::event::Role;
use crate::fleet::code::{Code, step_at};
use crate::inbox::chat::Chat;
use crate::inbox::post::{By, Post, What};
use crate::inbox::scribe::{Scribe, message};
use crate::model::paths::hex;
use crate::model::testkit::{Answer, http_server};
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::{TOKEN, is, reply};
use crate::session::ask::{Ask, Want};
use crate::session::block::Block;
use crate::session::event::{Body, Event, Opened};
use crate::session::log::testkit::opened;

/// Set to write down what is told now instead of comparing with it.
const RECORD: &str = "CDECK_RECORD_TOLD";
const FOLDER: &str = "goldens/told";
const NOBODY: Value = Value::Null;
/// The first hour of 2026, when the conversation `s1` is held, and the moment that every time of the
/// test itself is written down as.
const THEN: u64 = 1_767_225_600_000;
const NOW: u64 = 1_767_312_000_000;

/// A model that makes a list, and then asks.
pub(super) fn model() -> String {
    let list = json!({ "add": [
        { "text": "Read the dates as UTC", "kind": "development" },
        { "text": "Warn when both are given", "kind": "development" },
    ] });
    let ask = json!({
        "question": "Which format?", "why": "Both readers are there.", "recommended": "CSV",
        "because": "It is the smaller one.", "undoable": false,
        "options": [{ "label": "CSV", "help": "One file" }, { "label": "JSON" }],
    });
    let (url, _) = http_server(move |request| {
        let (name, input) = if request.body.contains("tool_result") {
            ("ask", &ask)
        } else {
            ("list", &list)
        };
        let text = reply(
            &json!({ "type": "tool_use", "id": name, "name": name, "input": {} }),
            &json!({ "type": "input_json_delta", "partial_json": input.to_string() }),
            "tool_use",
        );
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

/// The log of a session, as the inbox is told of it.
struct Talk<'a> {
    chat: &'a Chat,
    scribe: Scribe,
    seq: u64,
}

impl Talk<'_> {
    fn logs(&mut self, body: Value) {
        self.seq += 1;
        let event = Event {
            seq: self.seq,
            at_ms: THEN + self.seq * 60_000,
            ms: None,
            body: serde_json::from_value::<Body>(body).unwrap(),
        };
        let posts = self.scribe.take(&event, self.chat);
        self.chat.post(posts).unwrap();
    }

    fn asks(&mut self, id: &str, title: &str, want: Value) {
        let want: Want = serde_json::from_value(want).unwrap();
        let ask = Ask {
            id: id.into(),
            ..Ask::new("s1".into(), title, want)
        };
        let mut body = json!(ask);
        body["event"] = "asked".into();
        self.logs(body);
    }

    /// The person writes the post `id` of a later minute.
    fn writes(&self, id: &str, body: Value) {
        let by = By::You {
            at: "browser".into(),
        };
        let what = serde_json::from_value::<What>(body).unwrap();
        let at = THEN + 3_600_000 + u64::from(id.as_bytes()[1]) * 1_000;
        let post = Post::new(id.into(), "s1".into(), at, by, what);
        assert_eq!(self.chat.post(vec![post]).unwrap(), 1);
    }
}

fn ended(said: &[&str], how: &Value) -> Value {
    json!({ "event": "ended", "said": said, "how": how })
}

fn text(words: &str) -> Value {
    json!([{ "kind": "text", "text": words }])
}

/// What was said, a plan with two versions, and a card.
fn works(talk: &mut Talk<'_>) {
    let said = |id: &str, words: &str| json!({ "event": "said", "id": id, "by": { "is": "owner", "at": "terminal" }, "content": text(words) });
    let replied = |id: &str, words: &str| {
        json!({ "event": "replied", "id": id, "upto": 0, "stop": "done",
            "parts": [{ "type": "text", "text": words }] })
    };
    talk.logs(said("p1", "How high is the tide at noon?"));
    talk.logs(replied("r1", "**2.1 m**, as measured at the pier."));
    talk.logs(ended(&["p1"], &json!("done")));
    talk.logs(said("p2", "Plan the export"));
    let first = "# Export\n\n## What comes out\n\nOne table for each month, with the **height** at noon.\n\n## Steps\n\n1. Read the months\n2. Write the tables\n";
    let second = first.replace(
        "2. Write the tables",
        "2. Write the tables, and a line for each year",
    );
    for (text_of, plan) in [("Ready to read.", first), ("With your comment.", &*second)] {
        let pile = talk.chat.piles().keep(plan.as_bytes()).unwrap();
        talk.logs(json!({ "event": "rang", "text": text_of,
            "paper": { "kind": "plan", "title": "Export", "path": "plans/export.md", "pile": pile } }));
    }
    talk.logs(json!({ "event": "rang", "text": "", "card": "results",
        "files": [{ "kind": "table", "columns": [{ "label": "month" }, { "label": "height" }], "rows": [["May", "2.1"]] }] }));
    talk.logs(json!({ "event": "rang", "text": "The file is there.",
        "quotes": [{ "of": { "from": "file", "path": "src/read.rs" }, "lines": [3, 4], "text": "fn read()" }] }));
}

/// Each kind of question, one of them answered.
fn asks_all(talk: &mut Talk<'_>) {
    talk.asks("q1", "Which port?", json!({ "kind": "text" }));
    talk.logs(json!({ "event": "answered", "ask": "q1", "by": { "is": "owner", "at": "browser" }, "value": "8080" }));
    talk.asks(
        "q2",
        "May it write there?",
        json!({ "kind": "permit", "grants": [
        { "label": "Once", "what": "cp a /srv/a", "scope": "once" } ] }),
    );
    talk.asks(
        "q3",
        "It wants to run a command as root",
        json!({ "kind": "run", "command": "sudo apt install jq",
        "folder": "/work/tides", "files": [{ "path": "fix.sh", "text": "echo", "sum": "00" }] }),
    );
}

/// A conversation with everything in it that one can hold.
fn holds_a_talk(chat: &Chat) {
    let of = Opened {
        cwd: "/work/tides".into(),
        ..opened("s1")
    };
    let scribe = Scribe::of(of, None, String::new());
    let mut talk = Talk {
        chat,
        scribe,
        seq: 1,
    };
    works(&mut talk);
    asks_all(&mut talk);
    talk.logs(ended(
        &["p2"],
        &json!({ "failed": { "what": "The disk is full." } }),
    ));
    talk.logs(json!({ "event": "shown", "id": "p3", "asked": "/model", "blocks": text("Set.") }));
    let words = [Block::text("Say when the **export** is there")];
    let message = message(&"p4".into(), Role::User, &words);
    talk.writes("p4", json!({ "what": "message", "message": message }));
    talk.writes(
        "p5",
        json!({ "what": "sign", "of": "s1#4", "sign": "good" }),
    );
}

/// So much was said in `s1` before all that, one word every ten minutes, that a page brings it in
/// several steps. Only the first post names the lighthouse.
pub(super) fn holds_a_long_talk(chat: &Chat) {
    const SAID: u64 = 900;
    let posts = (0..SAID).map(|n| {
        let words = match n {
            0 => "The lighthouse has the longest record.".to_owned(),
            n => format!(
                "Reading {n}: the height at noon was {}.{} m.",
                n % 3,
                n % 10
            ),
        };
        let id = format!("long{n}");
        let message = message(&id.as_str().into(), Role::User, &[Block::text(words)]);
        let by = By::You {
            at: "browser".into(),
        };
        let at = THEN - (SAID - n) * 600_000;
        Post::new(
            id.as_str().into(),
            "s1".into(),
            at,
            by,
            What::Message { message },
        )
    });
    chat.post(posts.collect()).unwrap();
}

/// What of an answer is another one each time: the folder of the test, its ids, the machine that it runs
/// on, and the time.
struct Steady {
    names: Vec<(String, &'static str)>,
    /// The random ids that were seen, which are numbered as they come.
    ids: RefCell<Vec<String>>,
}

/// A time of this test, as it stands within an id.
fn is_a_time(word: &str) -> bool {
    word.len() == 13 && word.parse().is_ok_and(|n: u64| n > NOW)
}

fn is_random(word: &str) -> bool {
    word.len() >= 16 && word.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Steady {
    fn text(&self, text: &str) -> String {
        let of = |text: String, (from, to): &(String, &str)| text.replace(from, to);
        let text = self.names.iter().fold(text.to_owned(), of);
        let words = text.split_inclusive(|c: char| !c.is_ascii_alphanumeric());
        words.map(|word| self.word(word)).collect()
    }

    /// A word, with the sign that ends it.
    fn word(&self, word: &str) -> String {
        let name = word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        if is_a_time(name) {
            return word.replace(name, &NOW.to_string());
        }
        if !is_random(name) {
            return word.to_owned();
        }
        let mut ids = self.ids.borrow_mut();
        let at = ids.iter().position(|id| id == name).unwrap_or_else(|| {
            ids.push(name.to_owned());
            ids.len() - 1
        });
        word.replace(name, &format!("x{}", at + 1))
    }

    fn value(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => self.text(text).into(),
            Value::Number(n) => {
                let is_now = n.as_u64().is_some_and(|n| n > NOW + 86_400_000);
                if is_now { NOW.into() } else { value.clone() }
            }
            Value::Array(all) => all.iter().map(|one| self.value(one)).collect(),
            Value::Object(all) => {
                let all = all.iter();
                all.map(|(name, one)| (self.text(name), self.field(name, one)))
                    .collect()
            }
            other => other.clone(),
        }
    }

    /// What this machine says of itself is that of an invented one.
    fn field(&self, name: &str, value: &Value) -> Value {
        match an_invented_machine().get(name) {
            _ if name == "options" => value.clone(),
            // Whether a program is installed is another matter on each machine.
            _ if name == "state" && (value["ready"].is_object() || value["fault"].is_object()) => {
                json!({ "ready": { "version": "0.8.0", "account": null } })
            }
            Some(invented) if is_alike(name, value, invented) => invented.clone(),
            _ => self.value(value),
        }
    }
}

fn an_invented_machine() -> Value {
    json!({
        "os": "linux", "arch": "x86_64", "version": "0.8.0", "cores": 8, "port": 34317, "load": 1.5, "room": 3,
        "memory": { "total": 64_000_000_000_u64, "free": 20_000_000_000_u64 },
        "disk": { "total": 64_000_000_000_u64, "free": 20_000_000_000_u64 },
        "gpus": [{ "name": "RTX 4090", "memory": { "total": 24_000_000_000_u64, "free": 6_000_000_000_u64 }, "busy": 75 }],
        "programs": ["cargo", "git"], "github": ["me", "us"], "harnesses": ["claude-code", "native"],
        "always_on": true, "runs": "zsh", "upto": [["x0", NOW, 1]],
        "looks": crate::link::facts::looks::of("linux", true),
        "wrong": [{ "grade": "warn", "text": "The disk is nearly full", "look": "disk" }],
    })
}

/// Whether `value` is what the machine of the test says there, and no other field of that name.
fn is_alike(name: &str, value: &Value, invented: &Value) -> bool {
    let kind = std::mem::discriminant::<Value>;
    match (value, invented) {
        (Value::Null, _) => name == "github",
        (Value::Array(all), Value::Array(of)) => {
            all.is_empty() || all.first().map(kind) == of.first().map(kind)
        }
        _ => kind(value) == kind(invented),
    }
}

fn path(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(FOLDER);
    folder.join(format!("{name}.json"))
}

fn holds(name: &str, told: &Value) {
    let now = serde_json::to_string_pretty(told).unwrap() + "\n";
    let path = path(name);
    if std::env::var_os(RECORD).is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &now).unwrap();
    }
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        now == before,
        "{name} is told otherwise now. If that is right, run this test once with {RECORD}=1 and see \
         that the page still makes the same of it. Now:\n{now}"
    );
}

/// A browser that was let in at `at`.
pub(super) async fn let_in(relay: &Relay, at: &Joined, code: &Code) -> (Browser, String, Pair) {
    let step = step_at(now_ms());
    let digits = code.digits(step).unwrap();
    let (other, own) = (key_of(at), own());
    let mut page = relay.browser(&other, &own).await;
    assert_eq!(tries(&mut page, &other, step, &digits).await["is"], "in");
    (page, hex(&own.public), own)
}

fn gits(at: &Path) {
    let all = [
        &["init", "-q", "-b", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=me",
            "-c",
            "user.email=me@example.com",
            "commit",
            "-qm",
            "first",
        ],
    ];
    for args in all {
        let git = std::process::Command::new("git")
            .args(args)
            .current_dir(at)
            .status();
        assert!(git.unwrap().success());
    }
}

/// What there is at `at` for a page to show: a folder with changes in it, a conversation that holds all that one can, a
/// session with a list and a question, and a note.
pub(super) async fn furnishes(at: &Joined) {
    let work = at.machine.work();
    std::fs::create_dir_all(work.join("src")).unwrap();
    gits(&work);
    std::fs::write(work.join("a.txt"), "other").unwrap();
    std::fs::write(work.join("new.txt"), "new").unwrap();
    holds_a_talk(&at.links().inbox_or().unwrap());
    at.machine.open("t2", "native").await;
    let say = json!({ "id": "o1", "at": "browser", "text": "Read the dates" });
    assert_eq!(at.writes("t2", say).await.0, 200);
    at.machine.read("t2", 0, is("asked")).await;
    let note = json!({ "id": "n1", "at": "browser", "title": "lab has no jq", "text": "Use python there" });
    assert_eq!(at.writes("memory", note).await.0, 200);
    at.talk("t2", |talk| talk["head"]["open"][0].is_object())
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_page_is_told_is_what_its_own_tests_read() {
    let (relay, at, code) = deck_with(model()).await;
    let (mut page, key, _) = let_in(&relay, &at, &code).await;

    furnishes(&at).await;
    let work = at.machine.work();
    // What a machine is comes apart from what works there.
    let has_asked = |row: &Value| {
        row["is"]["teams"][0]["now"]["state"] == "waiting" && row["is"]["cores"].is_u64()
    };
    at.sees(&at.id(), has_asked).await;
    let tells_of_it = |talk: &Value| talk["head"]["last"]["text"].to_string().contains("let in");
    at.talk("trouble", tells_of_it).await;
    let wanted = json!({ "folder": work, "cols": 90, "rows": 20 });
    let (_, opened) = page.call("POST", "terminals", &wanted).await;

    let home = at.home.root().parent().unwrap();
    let steady = Steady {
        ids: RefCell::default(),
        names: vec![
            (work.display().to_string(), "/home/me/work"),
            (home.display().to_string(), "/home/me"),
            (at.id(), "m1"),
            (crate::model::router_state::hostname(), "den"),
            (key.clone(), "b1"),
            (key.chars().take(12).collect(), "b1"),
            (crate::model::paths::hex(&key_of(&at)), "c1"),
            (opened["id"].as_str().unwrap().to_owned(), "e1"),
        ],
    };
    let calls = [
        ("machines", "machines"),
        ("rooms", "inbox"),
        ("talk", "inbox/s1"),
        ("asked", "inbox/t2"),
        ("memory", "inbox/memory"),
        ("decisions", "inbox/decisions"),
        ("papers", "inbox/papers"),
        ("trouble", "inbox/trouble"),
        ("search", "inbox/search?q=the%20tide"),
        ("session", "sessions/t2"),
        ("list", "sessions/t2/list"),
        ("tree", "sessions/t2/tree?at="),
        ("changed", "sessions/t2/changed"),
        ("commands", "sessions/t2/commands"),
        ("files", "sessions/t2/files?like=txt"),
        ("projects", "projects"),
        ("harnesses", "harnesses"),
        ("folder", "folder?at=~/work"),
        ("browsers", "browsers"),
        ("me", "browsers/me"),
        ("terminals", "terminals"),
    ];
    for (name, path) in calls {
        let (status, told) = page.call("GET", path, &NOBODY).await;
        assert_eq!(status, 200, "{path}: {told}");
        holds(name, &steady.value(&told));
    }
    let more = json!({ "id": "o2", "at": "browser", "text": "Say when it is done" });
    let yes = json!({ "id": "o3", "at": "phone", "value": { "allow": 0 } });
    for (name, path, body) in [("news", "s1", more), ("answer", "s1/ask.q2/answer", yes)] {
        let told = stream(&at, "inbox/events").await;
        assert_eq!(at.writes(path, body.clone()).await.0, 200);
        let is_it = |told: &Value| told["post"]["id"] == body["id"];
        holds(name, &steady.value(&first(told, is_it).await));
    }
    let is_state = |told: &Value| told["type"] == "STATE_SNAPSHOT";
    let told = first(stream(&at, "sessions/t2/ui").await, is_state).await;
    holds("state", &steady.value(&told["snapshot"]));
}

pub(super) type Told = futures_util::stream::BoxStream<'static, reqwest::Result<bytes::Bytes>>;

pub(super) async fn stream(at: &Joined, path: &str) -> Told {
    let request = at.machine.request("GET", path, TOKEN);
    Box::pin(request.send().await.unwrap().bytes_stream())
}

/// The first of what a stream tells that `is_it`.
pub(super) async fn first(mut told: Told, is_it: impl Fn(&Value) -> bool) -> Value {
    use futures_util::StreamExt as _;
    let mut held = String::new();
    let heard = async {
        while let Some(piece) = told.next().await {
            held.push_str(std::str::from_utf8(&piece.unwrap()).unwrap());
            let lines = held.lines().filter_map(|line| line.strip_prefix("data: "));
            let mut whole = lines.filter_map(|line| serde_json::from_str::<Value>(line).ok());
            if let Some(told) = whole.find(&is_it) {
                return told;
            }
        }
        panic!("the stream ended: {held}")
    };
    tokio::time::timeout(Duration::from_secs(15), heard)
        .await
        .unwrap()
}
