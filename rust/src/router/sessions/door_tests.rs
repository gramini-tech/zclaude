use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::super::{Given, Open};
use super::*;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::native::team::Brief;
use crate::session::event::{Author, Body};
use crate::session::ground::Ground;
use crate::session::list::Added;
use crate::wire::made::Fed;

#[allow(clippy::unnecessary_wraps)] // as the machine tells it
const fn memory(total: u64, free: u64) -> Option<Memory> {
    Some(Memory {
        total: total << 30,
        free: free << 30,
    })
}

#[test]
fn a_team_starts_where_there_is_memory_and_the_only_one_always() {
    let roomy = memory(32, 20);
    for (at_work, starting, memory, may) in [
        (0, 0, memory(2, 0), true),
        (1, 1, roomy, true),
        (2, 2, roomy, false),
        (7, 0, roomy, true),
        (8, 0, roomy, false),
        (1, 0, memory(32, 3), false),
        (1, 0, memory(2, 2), false),
        (40, 1, None, true),
        (40, 2, None, false),
    ] {
        assert_eq!(
            has_place(at_work, starting, 2, memory),
            may,
            "{at_work} {starting} {memory:?}"
        );
    }
}

#[test]
fn the_room_is_what_memory_and_load_both_leave() {
    let facts = |load, memory, cores| Facts {
        load,
        memory,
        cores,
    };
    let idle = facts(Some(0.0), memory(64, 60), Some(16));
    for (at_work, waiting, facts, more) in [
        (0, 0, idle, Some(8)),
        (10, 2, idle, Some(4)),
        (20, 0, idle, Some(0)),
        (0, 0, facts(Some(12.5), memory(64, 60), Some(16)), Some(1)),
        (0, 0, facts(Some(40.0), memory(64, 60), Some(16)), Some(0)),
        (0, 0, facts(Some(0.0), memory(64, 11), Some(16)), Some(1)),
        (0, 0, facts(None, memory(64, 60), None), Some(13)),
        (0, 0, facts(None, None, Some(8)), None),
    ] {
        assert_eq!(room(at_work, waiting, &facts), more, "{facts:?}");
    }
}

/// Workers that stay until they are told to go.
#[derive(Default)]
struct Workers {
    here: Mutex<Vec<String>>,
    /// The test is over, also where it failed: nobody is waited for.
    is_over: AtomicBool,
    moved: Condvar,
}

impl Workers {
    fn work(&self, id: &SessionId) {
        let name = id.as_str().to_owned();
        let mut here = self.here.lock().unwrap();
        here.push(name.clone());
        self.moved.notify_all();
        while here.contains(&name) && !self.is_over.load(Ordering::Relaxed) {
            here = self.moved.wait(here).unwrap();
        }
    }

    fn leaves(&self, id: &str) {
        self.here.lock().unwrap().retain(|one| one != id);
        self.moved.notify_all();
    }

    fn has(&self, id: &str, within: Duration) -> bool {
        let here = self.here.lock().unwrap();
        let is_there = |here: &mut Vec<String>| !here.iter().any(|one| one == id);
        let waited = self.moved.wait_timeout_while(here, within, is_there);
        !waited.unwrap().1.timed_out()
    }
}

struct Machine {
    dir: tempfile::TempDir,
    sessions: Arc<Sessions>,
    workers: Arc<Workers>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let here = self.workers.here.lock();
        self.workers.is_over.store(true, Ordering::Relaxed);
        drop(here);
        self.workers.moved.notify_all();
    }
}

impl Machine {
    /// One with memory for a single team.
    fn small() -> Self {
        Self::with(|| memory(4, 3))
    }

    fn with(memory: fn() -> Option<Memory>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let workers = Arc::new(Workers::default());
        let theirs = Arc::clone(&workers);
        let mut sessions = Sessions::new(
            Home::at(dir.path().join("cdeck")),
            Env::from_pairs([]),
            "key".into(),
            Box::new(move |id, _| {
                let theirs = Arc::clone(&theirs);
                Box::pin(async move {
                    blocking(move || theirs.work(&id)).await;
                    Ok(())
                })
            }),
            Box::new(|_| {}),
        );
        sessions.memory = memory;
        Self {
            dir,
            sessions: Arc::new(sessions),
            workers,
        }
    }

    fn open(&self, id: &str, parent: Option<&str>) {
        let brief = Brief {
            outcome: String::new(),
            evidence: String::new(),
            paths: vec![],
            kind: None,
            role: None,
            notes: None,
            up_to: None,
        };
        let open = Open {
            id: id.into(),
            ground: Ground::at(self.dir.path()),
            harness: Some("native".into()),
            profile: None,
            tier: None,
            image: Some("none".into()),
            path: None,
            room: None,
            set: std::collections::BTreeMap::new(),
            born: parent.map(|parent| (parent.into(), brief, Added::new("look"))),
            begun: None,
            title: None,
        };
        self.sessions.open(open).unwrap();
    }

    /// Something said to it, and its worker asked for.
    fn starts(&self, id: &str) {
        let id = SessionId::from(id);
        let journal = Journal::resume(&self.sessions.home, &id).unwrap();
        let said = self.order("p", What::Say { content: words() });
        journal.take(&said).unwrap();
        drop(journal);
        self.sessions.ensure_worker(&id, &self.sessions.line(&id));
    }

    /// Its worker has done what it was told, and goes.
    fn done(&self, id: &str) {
        let journal = Journal::resume(&self.sessions.home, &id.into()).unwrap();
        journal.end(None, TurnEnd::Done).unwrap();
        drop(journal);
        self.workers.leaves(id);
    }

    #[allow(clippy::unused_self)]
    fn order(&self, id: &str, what: What) -> Order {
        Order {
            id: id.into(),
            by: Author::Owner { at: String::new() },
            what,
        }
    }

    async fn tell(&self, to: &str, id: &str, what: What) -> Option<Result<(), Refused>> {
        let given = Given {
            id: id.into(),
            at: String::new(),
            what,
        };
        let by = Author::Owner { at: String::new() };
        let to = SessionId::from(to);
        let told = self.sessions.order(&to, by, given);
        let told = tokio::time::timeout(Duration::from_secs(3), told);
        let told = told.await.expect("it is answered at once").unwrap();
        told.map(|done| done.map(drop))
    }

    fn now(&self, id: &str) -> Value {
        self.sessions.show(&id.into()).unwrap()["now"].clone()
    }
}

fn words() -> Vec<crate::session::block::Block> {
    vec![crate::session::block::Block::text("Build it.")]
}

const SOON: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_that_is_held_for_an_instant_keeps_no_team_from_starting() {
    let machine = Machine::small();
    machine.open("a", None);
    let journal = Journal::resume(&machine.sessions.home, &"a".into()).unwrap();
    let id = SessionId::from("a");
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            drop(journal);
        });
        machine
            .sessions
            .ensure_worker(&id, &machine.sessions.line(&id));
    });
    assert!(machine.workers.has("a", SOON));
    machine.done("a");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_team_too_many_waits_with_what_it_was_told_and_starts_when_there_is_room() {
    let machine = Machine::small();
    for id in ["a", "b", "c", "d"] {
        machine.open(id, None);
    }
    machine.starts("a");
    assert!(machine.workers.has("a", SOON));
    let say = || What::Say { content: words() };
    for id in ["b", "c", "d"] {
        assert_eq!(machine.tell(id, "p1", say()).await, Some(Ok(())));
    }
    assert_eq!(machine.tell("b", "p1", say()).await, Some(Ok(())), "again");
    assert_eq!(machine.now("b")["state"], "queued");
    assert_eq!(machine.now("c")["before"], 1);
    assert_eq!(machine.sessions.at_work(), (1, 3));
    // It is in the log, once: a daemon that starts anew finds it there.
    let said = log::read(&machine.sessions.home, &"b".into(), 0).unwrap();
    let said = said.iter().filter(|e| matches!(e.body, Body::Said { .. }));
    assert_eq!(said.count(), 1);
    assert!(machine.sessions.has_work(&"b".into()));

    // A child of the team at work is let in; what is stopped leaves the queue.
    machine.open("child", Some("a"));
    machine.starts("child");
    assert!(machine.workers.has("child", SOON));
    machine.done("child");
    assert_eq!(machine.tell("b", "s1", What::Stop).await, Some(Ok(())));
    assert_eq!(machine.now("b")["state"], "idle");
    assert!(!machine.workers.has("c", Duration::from_millis(1500)));

    machine.done("a");
    let (last, line) = ("d".into(), machine.sessions.line(&"d".into()));
    let began = Instant::now();
    while !machine.workers.has("c", Duration::ZERO) && began.elapsed() < SOON {
        machine.sessions.ensure_worker(&last, &line);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(machine.workers.has("c", Duration::ZERO), "the next one");
    assert!(!machine.workers.has("d", Duration::from_millis(1500)));
    assert_eq!(machine.now("d")["before"], 0);
    machine.done("c");
    assert!(machine.workers.has("d", SOON));
    assert!(!machine.workers.has("b", Duration::ZERO), "it was stopped");
    machine.done("d");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_is_over_once_its_worker_says_what_it_does() {
    let machine = Machine::with(|| memory(4096, 4096));
    let ids: Vec<String> = (0..=at_once()).map(|n| format!("s{n}")).collect();
    for id in &ids {
        machine.open(id, None);
        machine.starts(id);
    }
    let last = ids.last().unwrap();
    let has_first = machine.workers.has("s0", SOON);
    let is_early = machine.workers.has(last, Duration::from_millis(500));
    let feed = Fed {
        state: Some("working".into()),
        ..Fed::default()
    };
    machine.sessions.feed(&"s0".into(), feed);
    // Long before a start that says nothing counts no more.
    let is_let_in = machine.workers.has(last, Duration::from_secs(2));
    assert_eq!((has_first, is_early, is_let_in), (true, false, true));
}

#[tokio::test]
async fn a_session_opened_twice_keeps_the_folder_it_was_given_first() {
    let machine = Machine::small();
    let open = |ground| {
        let id = SessionId::from("t1");
        machine.sessions.ready(&id, ground).unwrap().cwd
    };
    machine.open("t1", None);
    let other = machine.dir.path().join("other");
    let fresh = Ground::Folder {
        folder: other.clone(),
        fresh: true,
        repository: None,
    };
    assert_eq!(open(fresh), machine.dir.path());
    assert!(!other.exists());
}
