//! The whole harness against a model that answers from a script.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::harness::Models;
use crate::model::paths::Home;
use crate::model::testkit::{Answer, Requests, Seen, http_server};
use crate::native::guide::Guide;
use crate::native::tools::testkit::held;
use crate::session::block::Block;
use crate::session::event::{Author, Event, Listed, RunEnd, TurnEnd, Was};
use crate::session::ids::{ItemId, OrderId, RequestId, SessionId};
use crate::session::journal::{Journal, Taken};
use crate::session::list::{Added, How, ListChange};
use crate::session::live::Live;
use crate::session::log::{self, Writer};

mod commands;
mod held;
mod hooks;
mod later;
mod led;
mod line;
mod list;
mod opinion;
mod plan;
mod planning;
mod product;
mod question;
mod seen;
mod servers;
mod skills;
mod stall;
mod strong;
mod task;

/// What only a request that checks a final message holds.
const CHECK: &str = r#""tool_choice":{"type":"tool","name":"record_claims"}"#;

/// Whether a call asks where work of each kind goes or which machines there are, which this daemon
/// does not know.
fn is_unknown(target: &str) -> bool {
    target.ends_with("/places") || target.ends_with("/fleet")
}

/// What the model says next.
#[derive(Clone)]
enum Says {
    Words(&'static str),
    /// The same once there is a file `open` in this folder; it is told by a file of its own.
    Once(PathBuf, &'static str),
    Call(&'static str, Value),
    /// Several in one reply.
    Calls(Vec<(&'static str, Value)>),
    TooLong,
    /// No account has room until so many milliseconds from now.
    Full(u64),
    /// Not me: ask this plan's program.
    Program(&'static str),
}

/// The blocks of a reply, each with what fills it; the answer in place of one where there is none.
fn blocks(says: &Says) -> Result<Vec<(Value, Value)>, Answer> {
    let call = |name: &str, input: &Value| {
        (
            json!({"type":"tool_use","id":RequestId::fresh(),"name":name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":input.to_string()}),
        )
    };
    match says {
        Says::Words(text) | Says::Once(_, text) => Ok(vec![(
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
        )]),
        Says::Call(name, input) => Ok(vec![call(name, input)]),
        Says::Calls(all) => Ok(all.iter().map(|(name, input)| call(name, input)).collect()),
        Says::TooLong => {
            let error = json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9 tokens > 8 maximum"}});
            Err(Answer::status(400, &error.to_string()))
        }
        Says::Full(ms) => {
            let at = (wake::now_ms() + ms).to_string();
            let text = json!({"error":{"message":"nobody has room"}}).to_string();
            Err(Answer::status(503, &text).with_header("x-cdeck-again", &at))
        }
        Says::Program(plan) => Err(Answer::status(421, "{}").with_header("x-cdeck-program", plan)),
    }
}

fn stream(says: &Says) -> Answer {
    let blocks = match blocks(says) {
        Ok(blocks) => blocks,
        Err(answer) => return answer,
    };
    let mut events = vec![
        json!({"type":"message_start","message":{"id":"m","model":"m-1","usage":{"input_tokens":900}}}),
    ];
    for (at, (block, delta)) in blocks.into_iter().enumerate() {
        events.extend([
            json!({"type":"content_block_start","index":at,"content_block":block}),
            json!({"type":"content_block_delta","index":at,"delta":delta}),
            json!({"type":"content_block_stop","index":at}),
        ]);
    }
    events.extend([
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}),
        json!({"type":"message_stop"}),
    ]);
    let mut body = String::new();
    for event in events {
        let _ = write!(body, "data: {event}\n\n");
    }
    Answer::status(200, &body).with_header("content-type", "text/event-stream")
}

struct Rig {
    dir: tempfile::TempDir,
    home: Home,
    work: PathBuf,
    journal: Arc<Journal>,
    running: Option<Box<dyn Running>>,
    base: String,
    seen: Requests,
    /// What the model says of the claims of a final message; it finds none once that is over.
    checks: Arc<Mutex<VecDeque<Says>>>,
    orders: u32,
    line: line::Line,
}

/// Files that are there from the start.
fn written(dir: &Path, files: &[(&str, &Value)]) {
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = text
            .as_str()
            .map_or_else(|| text.to_string(), str::to_owned);
        std::fs::write(path, text).unwrap();
    }
}

/// The log of a new session `s`, with what whoever leads it has given it.
fn logged(home: &Home, work: &Path, brief: Option<(&Brief, Added)>) {
    let mut opened = log::testkit::opened("s");
    opened.cwd = work.to_owned();
    opened.parent = brief.as_ref().map(|_| "p".into());
    let mut log = Writer::open(home, opened).unwrap();
    let Some((brief, item)) = brief else {
        return;
    };
    let told = brief.told(&item);
    log.append(told).unwrap();
    let given = Body::Listed(Listed {
        item: "i1".into(),
        change: ListChange::Add(item),
        by: Some(Author::Session {
            session: "p".into(),
        }),
        heard: None,
    });
    log.append(given).unwrap();
}

type Script = Mutex<VecDeque<Says>>;

fn replied(request: &Seen, script: &Script, checks: &Script) -> Answer {
    if request.body.contains(CHECK) {
        let next = checks.lock().unwrap().pop_front();
        let none = Says::Call("record_claims", json!({ "claims": [] }));
        return stream(&next.unwrap_or(none));
    }
    if is_unknown(&request.target) {
        return Answer::status(404, "{}");
    }
    let next = script.lock().unwrap().pop_front();
    if let Some(Says::Once(at, _)) = &next {
        std::fs::write(at.join("model"), "").unwrap();
        while !at.join("open").exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    stream(&next.unwrap_or(Says::Words("done")))
}

/// Most tests are about something else than how hard is thought.
fn thinks_at_medium(dir: &Path) {
    let settings = dir.join("claude/settings.json");
    if !settings.exists() {
        std::fs::create_dir_all(dir.join("claude")).unwrap();
        std::fs::write(settings, "{\"effortLevel\":\"medium\"}").unwrap();
    }
}

impl Rig {
    /// A session whose model says `script`, and "done" once that is over.
    fn new(script: Vec<Says>) -> Self {
        Self::with(&[], script)
    }

    /// The same with these files there from the start.
    fn with(files: &[(&str, &Value)], script: Vec<Says>) -> Self {
        Self::born(files, script, None)
    }

    /// The same for a session that the session `p` has started with this brief.
    fn born(files: &[(&str, &Value)], script: Vec<Says>, brief: Option<&Brief>) -> Self {
        let item = brief.map(|brief| {
            let item = Added::new(brief.outcome.clone());
            brief.kind.map_or(item.clone(), |kind| item.of(kind))
        });
        Self::born_for(files, script, brief.zip(item))
    }

    /// The same with the item that is the first of its list.
    fn born_for(
        files: &[(&str, &Value)],
        script: Vec<Says>,
        brief: Option<(&Brief, Added)>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path(), files);
        let home = Home::at(dir.path().join("home"));
        let real = crate::model::spelling::real(dir.path()).unwrap();
        let work = real.join("work");
        std::fs::create_dir_all(&work).unwrap();
        // Most tests are about something else than how a problem begins. A project with settings
        // of its own has product go first.
        let kept = boot::Places::of(&work, &home, &Env::default()).kept();
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("guard.toml"), "disable = [\"product\"]\n").unwrap();
        thinks_at_medium(dir.path());
        logged(&home, &work, brief);
        let script = Mutex::new(VecDeque::from(script));
        let checks: Arc<Mutex<VecDeque<Says>>> = Arc::default();
        let of_claims = Arc::clone(&checks);
        let looks = std::sync::atomic::AtomicUsize::new(0);
        let (base, seen) = http_server(move |request| {
            if request.target.ends_with("/mcp") {
                return servers::signed_in(request, &looks);
            }
            replied(request, &script, &of_claims)
        });
        let journal = Arc::new(Journal::resume(&home, &"s".into()).unwrap());
        let mut rig = Self {
            dir,
            home,
            work,
            journal,
            running: None,
            base,
            seen,
            checks,
            orders: 0,
            line: line::Line::default(),
        };
        rig.start();
        rig
    }

    fn start(&mut self) {
        let config = self.dir.path().join("claude");
        let env = Env::from_pairs([
            ("HOME", self.dir.path().to_str().unwrap()),
            ("CLAUDE_CONFIG_DIR", config.to_str().unwrap()),
        ]);
        let start = Start {
            journal: Arc::clone(&self.journal),
            daemon: self.line.to(&self.journal),
            live: Live::default(),
            place: Place::Headless,
            models: Models {
                base: self.base.clone(),
                ticket: "t".into(),
                socket: None,
                profile: None,
                agent: None,
            },
            env,
            program: tools::testkit::program(self.dir.path()),
        };
        self.running = Some(begin(start, Keeper::Here).unwrap_or_else(|f| panic!("{f}")));
    }

    /// Start again with what was logged while nothing ran.
    fn restart_after(&mut self, logged: Vec<Body>) {
        self.running = None;
        self.line.ends();
        let home = self.home.clone();
        self.journal = Arc::new(loop {
            // The loop's own hold on the log ends a moment after it.
            self.journal = Arc::new(placeholder(&home));
            if let Ok(journal) = Journal::resume(&home, &"s".into()) {
                break journal;
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        for body in logged {
            self.journal.append(body).unwrap();
        }
        self.start();
    }

    fn order(&mut self, what: What) -> Result<(), Refused> {
        held(self.ordered(what))
    }

    async fn ordered(&mut self, what: What) -> Result<(), Refused> {
        self.ordered_by(Author::Owner { at: "test".into() }, what)
            .await
    }

    async fn ordered_by(&mut self, by: Author, what: What) -> Result<(), Refused> {
        self.orders += 1;
        let order = Order {
            id: OrderId(format!("o{}", self.orders)),
            by,
            what,
        };
        let running = self.running.as_mut().unwrap();
        // As a worker carries it out.
        if let Some(done) = running.command(&order).await {
            return done;
        }
        assert_eq!(self.journal.take(&order), Ok(Taken::New));
        running.order(&order).await
    }

    fn set(&mut self, values: &[(&str, Value)]) {
        let values = values.iter().cloned();
        let values = values.map(|(key, value)| (key.to_owned(), value)).collect();
        self.order(What::Set { values }).unwrap();
    }

    async fn say(&mut self, text: &str) {
        let before = self.seen.lock().unwrap().len();
        let content = vec![Block::text(text)];
        self.ordered(What::Say { content }).await.unwrap();
        self.quiet(before + 1).await;
    }
}

/// The question that stops everything is asked, and the worker is killed: its log is as it was
/// then, whatever it would still have written as it ended.
async fn killed_while_it_asks() -> Rig {
    let question = json!({ "question": "How long?", "recommended": "90 days", "undoable": false,
        "options": ["30 days", "90 days"] });
    let mut rig = Rig::new(vec![Says::Call("ask", question), Says::Words("thanks")]);
    let content = vec![Block::text("go")];
    rig.order(What::Say { content }).unwrap();
    while rig.journal.now().asks.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let log = rig.home.sessions().join("s/log.jsonl");
    let then = std::fs::read(&log).unwrap();
    rig.running = None;
    rig.line.ends();
    rig.journal = Arc::new(placeholder(&rig.home));
    while Journal::resume(&rig.home, &"s".into()).is_err() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    std::fs::write(&log, then).unwrap();
    rig.restart_after(vec![]);
    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_outlives_the_worker_that_asked_it() {
    let mut rig = killed_while_it_asks().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let now = rig.journal.now();
    assert_eq!((now.asks.len(), now.state.word()), (1, "waiting"));
    let ask = now.asks[0].id.clone();
    let value = json!({ "answer": "30 days" });
    rig.order(What::Answer { ask, value }).unwrap();
    rig.quiet(2).await;
    let words = rig.last_words();
    assert!(words.contains("The user answered: 30 days"), "{words}");
    let bodies = rig.bodies();
    let ends = bodies.iter().filter(|b| matches!(b, Body::Ran { .. }));
    assert_eq!(ends.count(), 1, "the call ends once, with the answer");
    assert_eq!(rig.end(), TurnEnd::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_turn_whose_question_was_taken_up_again() {
    let mut rig = killed_while_it_asks().await;
    rig.order(What::Stop).unwrap();
    rig.quiet(1).await;
    assert_eq!(rig.end(), TurnEnd::Stopped);
    assert_eq!(rig.journal.now().asks, vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_counts_from_the_moment_something_was_asked_and_not_before() {
    let mut rig = Rig::new(vec![]);
    rig.quiet(0).await;
    rig.order(What::Stop).unwrap();
    rig.say("one").await;
    assert_eq!(
        rig.end(),
        TurnEnd::Done,
        "nothing was at work to be stopped"
    );
    let content = vec![Block::text("two")];
    rig.order(What::Say { content }).unwrap();
    rig.order(What::Stop).unwrap();
    rig.quiet(1).await;
    assert_eq!(rig.end(), TurnEnd::Stopped);
    rig.say("three").await;
    assert_eq!(rig.end(), TurnEnd::Done);
}

/// A journal of nothing, to let go of the one that is held.
fn placeholder(home: &Home) -> Journal {
    let id = format!("other{}", ItemId::fresh());
    let opened = log::testkit::opened(&id);
    let id = opened.id.clone();
    drop(Writer::open(home, opened).unwrap());
    Journal::resume(home, &id).unwrap()
}

fn write(path: &str, text: &str) -> Says {
    Says::Call(
        "edit",
        json!({ "changes": [{ "path": path, "create": text }] }),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn each_request_starts_with_the_one_before_also_after_a_restart() {
    let mut rig = Rig::new(vec![
        write("a.txt", "one\n"),
        Says::Call("look", json!({"ops":[{"read":{"path":"a.txt"}}]})),
        Says::Words("written"),
        Says::Call("shell", json!({"run":"cat a.txt"})),
    ]);
    rig.say("make a file").await;
    rig.restart_after(vec![]);
    rig.say("and show it").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    let requests = rig.requests();
    assert_eq!(requests.len(), 5);
    for pair in requests.windows(2) {
        let before = pair[0].strip_suffix("]}]}").unwrap();
        // The limit of the reply is no part of what is cached.
        let body = |r: &str| r[r.find("\"tools\"").unwrap()..].to_owned();
        assert!(
            body(&pair[1]).starts_with(&body(before)),
            "{}\n\n{}",
            pair[0],
            pair[1]
        );
    }
    assert!(rig.last_words().contains("one"));
}

#[tokio::test(flavor = "multi_thread")]
async fn going_back_takes_words_and_files_and_the_log_keeps_both() {
    let script = vec![
        write("a.txt", "one\n"),
        Says::Words("made it"),
        Says::Call("shell", json!({"run":"echo two > a.txt; echo b > b.txt"})),
        Says::Words("changed it"),
    ];
    let mut rig = Rig::new(script);
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&rig.work)
        .status()
        .unwrap();
    rig.say("make a file").await;
    rig.say("change it with a command").await;
    let file = rig.work.join("a.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");
    let to = rig.seq_of("change it with a command");
    assert!(matches!(
        rig.order(What::Rewind { to: to + 1 }),
        Err(Refused::Invalid(_))
    ));
    rig.order(What::Rewind { to }).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "one\n",
        "{:#?}",
        rig.bodies()
    );
    assert!(!rig.work.join("b.txt").exists());
    rig.say("something else").await;
    let words = rig.last_words();
    assert!(words.contains("made it") && words.contains("something else"));
    assert!(
        !words.contains("with a command") && !words.contains("changed it"),
        "{words}"
    );
    // Going back is taken back in the same way.
    let events = rig.journal.events().unwrap();
    let rewound = events
        .iter()
        .find(|e| matches!(e.body, Body::Rewound { .. }))
        .unwrap()
        .seq;
    rig.order(What::Rewind { to: rewound }).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");
    rig.say("again").await;
    let words = rig.last_words();
    assert!(
        words.contains("changed it") && !words.contains("something else"),
        "{words}"
    );
    let Body::Rewound { touched, .. } = &rig.bodies()[usize::try_from(rewound).unwrap() - 1] else {
        panic!("no rewind")
    };
    assert!(touched.iter().all(|t| t.before != Was::Lost));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_request_says_its_size_as_the_model_last_counted_it() {
    let mut rig = Rig::new(vec![Says::Words("one"), Says::Words("two")]);
    rig.say("first").await;
    // What was billed, and a third of the letters that came after it.
    rig.say(&"word ".repeat(3_000)).await;
    let sizes: Vec<u64> = {
        let seen = rig.seen.lock().unwrap();
        let of = |r: &Seen| r.header("x-cdeck-size")?.parse().ok();
        seen.iter().filter_map(of).collect()
    };
    assert_eq!(sizes.len(), 2, "{sizes:?}");
    assert!((909 + 5_000..909 + 6_000).contains(&sizes[1]), "{sizes:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_is_rolled_when_asked_and_what_was_said_stays_word_for_word() {
    let mut rig = Rig::new(vec![
        Says::Words("the first answer"),
        Says::Words("Summary: it went well."),
        Says::Words("the second answer"),
    ]);
    rig.say("Never use tabs in this project.").await;
    rig.order(What::compact()).unwrap();
    rig.quiet(2).await;
    let folding = |b: &&Body| matches!(b, Body::Folding { .. });
    assert_eq!(rig.bodies().iter().filter(folding).count(), 1);
    assert!(!rig.journal.is_folding(), "the next window ends it");
    let windows = |rig: &Rig| {
        rig.bodies()
            .iter()
            .filter(|b| matches!(b, Body::Window { .. }))
            .count()
    };
    assert_eq!(windows(&rig), 2);
    rig.say("go on").await;
    let words = rig.last_words();
    assert!(words.contains("Never use tabs in this project."), "{words}");
    assert!(words.contains("Summary: it went well.") && words.contains("go on"));
    // The last exchange stays as it was.
    assert!(
        words.contains(r#""role":"assistant","content":[{"type":"text","text":"the first answer""#)
    );
    // The summary was asked for behind the conversation as it stood.
    let requests = rig.requests();
    let tools = |r: &str| r[r.find("\"tools\"").unwrap()..].to_owned();
    assert!(tools(&requests[1]).starts_with(tools(&requests[0]).strip_suffix("]}]}").unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn folding_up_that_comes_to_nothing_is_over_and_said_to_be() {
    let mut rig = Rig::new(vec![]);
    let folds = |rig: &Rig| -> Vec<Body> {
        let all = rig.bodies().into_iter();
        all.filter(|b| matches!(b, Body::Folding { .. })).collect()
    };
    // Nothing has been said yet.
    rig.order(What::compact()).unwrap();
    rig.quiet(0).await;
    assert_eq!(folds(&rig), [Body::Folding { off: true }]);
    // The worker went away in the middle of it.
    rig.journal.append(Body::Folding { off: false }).unwrap();
    rig.restart_after(vec![]);
    rig.quiet(0).await;
    assert!(!rig.journal.is_folding(), "{:?}", folds(&rig));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_does_not_fit_is_folded_once_and_then_the_turn_fails() {
    let mut rig = Rig::new(vec![
        Says::Words("hello"),
        Says::TooLong,
        Says::Words("the summary"),
        Says::Words("it fits now"),
        Says::TooLong,
        Says::TooLong,
        Says::TooLong,
    ]);
    rig.say("hi").await;
    rig.say("more").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    assert_eq!(rig.requests().len(), 4);
    rig.say("and more").await;
    assert!(matches!(rig.end(), TurnEnd::Failed(_)), "{:?}", rig.end());
    assert_eq!(rig.requests().len(), 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_background_command_wakes_the_model_and_a_lost_one_is_said() {
    let mut rig = Rig::new(vec![
        Says::Call(
            "shell",
            json!({"run":"sleep 0.4; echo built","background":true}),
        ),
        Says::Words("It builds."),
        Says::Words("It is built."),
        Says::Call("shell", json!({"run":"sleep 60","background":true})),
        Says::Words("It runs."),
    ]);
    rig.say("build it").await;
    rig.quiet(3).await;
    let words = rig.last_words();
    assert!(
        words.contains("has ended: exit code 0") && words.contains("built"),
        "{words}"
    );
    let asked = |rig: &Rig| rig.requests().len();
    assert_eq!(asked(&rig), 3);
    let content = vec![Block::text("run it")];
    rig.order(What::Say { content }).unwrap();
    while rig.end() != TurnEnd::Done || asked(&rig) < 5 || !rig.journal.unanswered().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rig.restart_after(vec![]);
    rig.say("how is it?").await;
    assert!(
        rig.last_words()
            .contains("was ended together with the session")
    );
    let told = rig.last_words().matches("was ended together").count();
    assert_eq!(told, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_promise_that_nothing_will_keep_is_answered_once() {
    let mut rig = Rig::new(vec![
        Says::Words("Started. I\u{2019}ll report back when it is done."),
        Says::Words("I'll let you know."),
    ]);
    rig.say("watch the server").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    assert_eq!(rig.requests().len(), 2);
    assert!(
        rig.last_words()
            .contains("nothing runs that would wake you")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_that_were_written_as_text_are_asked_for_again_once() {
    let written = "<invoke name=\"shell\">\n<parameter name=\"run\">ls</parameter>\n</invoke>";
    let mut rig = Rig::new(vec![
        Says::Words(written),
        Says::Words("There is nothing in it."),
        Says::Words(written),
        Says::Words(written),
    ]);
    rig.say("what is here?").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    assert_eq!(rig.requests().len(), 2);
    assert!(rig.last_words().contains("as real tool calls"));
    let sent = rig.requests()[1].clone();
    assert!(!sent.contains("</invoke>"), "the model would copy it");

    rig.say("and now?").await;
    assert!(matches!(rig.end(), TurnEnd::Failed(why) if why.what.contains("as text, twice")));
    assert_eq!(rig.requests().len(), 4);
}

/// Three and a half letters are a token in this text, near enough. The rules of good work stand in
/// it since a measured run was told 20,700 tokens of them by subject, in ten pieces along the way;
/// a text twice as long made the model do about half as much again for no better result.
#[test]
fn what_every_session_starts_with_stays_small() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("home"));
    let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
    let boot = Boot::read(boot::Places::of(dir.path(), &home, &env), &env).unwrap();
    let size = |guide: Guide| {
        let system = boot.system(guide, &std::collections::BTreeSet::new());
        let all = [system, tools::definitions(guide)].map(|part| part.to_string().len());
        (all.iter().sum::<usize>() * 2 / 7, all)
    };
    let ((full, parts), (light, _)) = (size(Guide::Full), size(Guide::Light));
    assert!(full <= 3600 && light < full, "{full}, {light}: {parts:?}");
}

fn hook(command: &str) -> Value {
    json!([{ "hooks": [{ "type": "command", "command": command }] }])
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_are_heard_at_each_moment_of_a_turn() {
    let settings = json!({ "hooks": {
        "SessionStart": hook("echo the house has rules"),
        "UserPromptSubmit": hook("grep -q forbidden && { echo no such thing >&2; exit 2; }; exit 0"),
        "Stop": hook("grep -q '\"stop_hook_active\":false' && { echo run the check >&2; exit 2; }; exit 0"),
        "SessionEnd": hook("touch ended"),
    } });
    let mut rig = Rig::with(
        &[("claude/settings.json", &settings)],
        vec![Says::Words("first"), Says::Words("checked")],
    );
    rig.say("go").await;
    // The end was not let through once, and only once.
    assert_eq!((rig.requests().len(), rig.end()), (2, TurnEnd::Done));
    assert!(rig.requests()[0].contains("the house has rules"));
    assert!(rig.last_words().contains("run the check"));
    assert!(
        rig.last_words()
            .contains("write only what is to be added to it")
    );
    // A prompt that is refused reaches no model, and does not come back with the next one.
    let content = vec![Block::text("the forbidden thing")];
    rig.order(What::Say { content }).unwrap();
    rig.quiet(2).await;
    assert!(matches!(rig.end(), TurnEnd::Failed(why) if why.what.contains("no such thing")));
    rig.say("go on").await;
    assert_eq!(rig.end(), TurnEnd::Done);
    assert!(!rig.last_words().contains("forbidden"));
    // A session that goes on hears the same words only once.
    rig.restart_after(vec![]);
    rig.say("and now").await;
    assert_eq!(rig.last_words().matches("the house has rules").count(), 1);
    rig.order(What::End).unwrap();
    assert!(rig.work.join("ended").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_project_brings_waits_for_a_yes() {
    let settings =
        json!({ "hooks": { "PreToolUse": hook("echo the project says no >&2; exit 2") } });
    let shell = || Says::Call("shell", json!({ "run": "echo ran" }));
    let mut rig = Rig::with(
        &[("work/.claude/settings.json", &settings)],
        vec![shell(), Says::Words("ran"), shell(), Says::Words("not")],
    );
    let asks = rig.journal.now().asks;
    let [ask] = &*asks else { panic!("{asks:?}") };
    assert!(ask.why[0].say().contains("the project says no"), "{ask:?}");
    // It stops nothing: the session works without it.
    rig.say("go").await;
    assert!(!rig.last_words().contains("the project says no"));
    let ask = ask.id.clone();
    let value = crate::session::ask::allow(0);
    rig.order(What::Answer { ask, value }).unwrap();
    rig.say("again").await;
    assert!(rig.last_words().contains("the project says no"));
    // The same question is not asked again.
    rig.restart_after(vec![]);
    assert_eq!(rig.journal.now().asks, vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mode_can_be_changed_while_it_works() {
    let mut rig = Rig::new(vec![write("a.txt", "one\n"), Says::Words("no")]);
    rig.set(&[("mode", json!("plan"))]);
    rig.say("make a file").await;
    assert!(rig.last_words().contains("plan mode") && !rig.work.join("a.txt").exists());
}

#[test]
fn a_reply_is_as_long_as_the_person_said_within_the_model_and_the_window() {
    let limit = super::turn::reply_limit;
    for ((room, size, model, person), most) in [
        ((200_000, 10_000, None, None), 25_000),
        ((1_000_000, 10_000, None, None), 32_000),
        ((1_000_000, 10_000, Some(8_000), None), 8_000),
        ((1_000_000, 10_000, None, Some(64_000)), 64_000),
        ((1_000_000, 10_000, Some(8_000), Some(64_000)), 8_000),
        ((1_000_000, 10_000, Some(64_000), Some(9_000)), 9_000),
        ((100_000, 90_000, None, Some(64_000)), 8_000),
        ((100_000, 100_000, None, Some(64_000)), 1_000),
    ] {
        assert_eq!(limit(room, size, model, person), most, "{room} {size}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_reply_is_asked_for_when_the_settings_do() {
    let set = json!({ "env": { "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "40000" } });
    let mut rig = Rig::with(&[("claude/settings.json", &set)], vec![]);
    for (said, most) in [("one", 16_000), ("two", 40_000)] {
        rig.say(said).await;
        let request: Value = serde_json::from_str(rig.requests().last().unwrap()).unwrap();
        assert_eq!(request["max_tokens"], json!(most), "{said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_and_its_effort_follow_what_was_set_last() {
    let mut rig = Rig::with(
        &[("claude/settings.json", &json!({ "effortLevel": "high" }))],
        vec![],
    );
    let asked = |rig: &Rig| {
        let request: Value = serde_json::from_str(rig.requests().last().unwrap()).unwrap();
        (request["model"].clone(), request["output_config"].clone())
    };
    rig.say("one").await;
    assert_eq!(asked(&rig), (json!("T2"), json!({ "effort": "high" })));
    rig.set(&[("tier", json!("T1")), ("effort", json!("max"))]);
    rig.say("two").await;
    assert_eq!(asked(&rig), (json!("T1"), json!({ "effort": "max" })));
    // Another worker knows it from the log.
    rig.restart_after(vec![]);
    rig.say("three").await;
    assert_eq!(asked(&rig), (json!("T1"), json!({ "effort": "max" })));
}
