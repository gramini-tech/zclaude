use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;

use super::*;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::drive::{Changes, DriveFile};
use crate::sync::testkit::{Machine, machine};

/// A vault folder shared by the watch's connection and the test.
struct Folder(Arc<MemoryDrive>, Arc<AtomicBool>);

impl Drive for Folder {
    fn list(&self) -> Result<Vec<DriveFile>> {
        self.0.list()
    }
    fn read(&self, id: &str) -> Result<String> {
        self.0.read(id)
    }
    fn create(&self, name: &str, text: &str) -> Result<String> {
        self.0.create(name, text)
    }
    fn update(&self, id: &str, text: &str) -> Result<()> {
        self.0.update(id, text)
    }
    fn remove(&self, id: &str) -> Result<()> {
        self.0.remove(id)
    }
    fn start_page_token(&self) -> Result<String> {
        self.0.start_page_token()
    }
    fn changes(&self, token: &str) -> Result<Changes> {
        if self.1.load(Ordering::SeqCst) {
            return Err(OFFLINE);
        }
        self.0.changes(token)
    }
}

const OFFLINE: SyncError = SyncError::Unreachable("Google Drive");

#[derive(Default)]
struct Scene {
    /// Drive does not answer: neither a look nor a new connection.
    offline: Arc<AtomicBool>,
    now: Cell<i64>,
    rounds: Cell<u32>,
    script: RefCell<Vec<Result<Outcome>>>,
    signed_in: Cell<bool>,
    notified: RefCell<Vec<(String, String)>>,
    /// What happens in the vault while a round runs.
    during: RefCell<Option<Box<dyn Fn()>>>,
}

/// A watch on a scratch machine whose sync is on, with scripted rounds and a clock the test turns.
struct Bench {
    m: Machine,
    drive: Arc<MemoryDrive>,
    scene: Rc<Scene>,
    connect: Box<dyn Fn() -> Result<Option<Box<dyn Drive>>>>,
    round: Box<dyn Fn(&dyn Drive) -> Result<Outcome>>,
    now: Box<dyn Fn() -> i64>,
    notify: Box<dyn Fn(&str, &str)>,
}

impl Bench {
    fn new() -> Self {
        let m = machine();
        state::update(&m.home, "host", |s| {
            s.session = Some("s1".into());
            s.fsm.state = FsmState::Idle;
        })
        .unwrap();
        let drive = Arc::new(MemoryDrive::new());
        let scene = Rc::new(Scene {
            now: Cell::new(1_000_000),
            signed_in: Cell::new(true),
            ..Scene::default()
        });
        let (s1, d1) = (Rc::clone(&scene), Arc::clone(&drive));
        let s2 = Rc::clone(&scene);
        let s3 = Rc::clone(&scene);
        let s4 = Rc::clone(&scene);
        Self {
            m,
            drive,
            connect: Box::new(move || {
                if s1.offline.load(Ordering::SeqCst) {
                    return Err(OFFLINE);
                }
                Ok(s1.signed_in.get().then(|| {
                    Box::new(Folder(Arc::clone(&d1), Arc::clone(&s1.offline))) as Box<dyn Drive>
                }))
            }),
            round: Box::new(move |_| {
                s2.rounds.set(s2.rounds.get() + 1);
                if let Some(act) = s2.during.borrow_mut().take() {
                    act();
                }
                let mut script = s2.script.borrow_mut();
                if script.is_empty() {
                    Ok(Outcome::default())
                } else {
                    script.remove(0)
                }
            }),
            now: Box::new(move || s3.now.get()),
            notify: Box::new(move |label, code| {
                s4.notified
                    .borrow_mut()
                    .push((label.to_owned(), code.to_owned()))
            }),
            scene,
        }
    }

    fn watch(&self) -> Watch<'_> {
        Watch::resume(Deps {
            home: &self.m.home,
            env: &self.m.env,
            connect: &*self.connect,
            round: &*self.round,
            now: &*self.now,
            notify: &*self.notify,
            label: "host".into(),
        })
        .unwrap()
    }

    fn record(&self) -> SyncState {
        state::read(&self.m.home, "host").unwrap()
    }

    fn rounds(&self) -> u32 {
        self.scene.rounds.get()
    }
}

fn failure() -> Result<Outcome> {
    Err(SyncError::Drive("Drive answered 503: down".into()))
}

#[test]
fn starting_connects_runs_a_round_and_rests_in_idle_with_the_change_token_kept() {
    let b = Bench::new();
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(watch.state(), FsmState::Idle);
    assert_eq!(b.rounds(), 1);
    let record = b.record();
    assert_eq!(record.fsm.state, FsmState::Idle);
    assert!(record.page_token.is_some(), "the token to look from next");
    assert!(record.fingerprint.is_some());
}

#[test]
fn a_tick_looks_and_runs_a_round_only_when_drive_or_a_local_file_changed() {
    let b = Bench::new();
    let mut watch = b.watch();
    watch.send(Event::Start);
    watch.send(Event::Tick);
    assert_eq!(b.rounds(), 1, "nothing changed: no round");
    b.drive.plant("journal-other.json", "{}");
    watch.send(Event::Tick);
    assert_eq!(b.rounds(), 2, "another machine wrote a file");
    watch.send(Event::Tick);
    assert_eq!(b.rounds(), 2);
    std::fs::write(b.m.home.route_table(), "{}").unwrap();
    watch.send(Event::Tick);
    assert_eq!(b.rounds(), 3, "a local synced file changed");
    watch.send(Event::Tick);
    assert_eq!(
        b.rounds(),
        3,
        "what the round wrote is not a change made since"
    );
}

#[test]
fn failures_back_off_thirty_seconds_doubling_to_ten_minutes_and_a_success_resets() {
    let b = Bench::new();
    *b.scene.script.borrow_mut() = (0..8).map(|_| failure()).collect();
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(watch.state(), FsmState::Waiting);
    let mut waits = Vec::new();
    for _ in 0..7 {
        let record = b.record();
        waits.push(record.fsm.retry_at.unwrap() - b.scene.now.get());
        assert!(record.last_error.as_deref().unwrap().contains("503"));
        // Before the deadline a tick does nothing; at it, a round.
        let before = b.rounds();
        watch.send(Event::Tick);
        assert_eq!(b.rounds(), before);
        b.scene.now.set(record.fsm.retry_at.unwrap());
        watch.send(Event::Tick);
    }
    assert_eq!(
        waits,
        [30_000, 60_000, 120_000, 240_000, 480_000, 600_000, 600_000]
    );
    assert_eq!(b.record().fsm.failures, 8);
    b.scene.now.set(b.record().fsm.retry_at.unwrap());
    watch.send(Event::Tick);
    assert_eq!(watch.state(), FsmState::Idle, "the ninth round succeeded");
    let record = b.record();
    assert_eq!((record.fsm.failures, record.fsm.retry_at), (0, None));
}

/// Turn the clock to the end of the backoff and wake the watch.
fn after_the_pause(b: &Bench, watch: &mut Watch<'_>) {
    b.scene.now.set(b.record().fsm.retry_at.unwrap());
    watch.send(Event::Tick);
}

#[test]
fn a_look_that_gets_no_answer_backs_off_says_so_only_when_it_lasts_and_recovers() {
    let b = Bench::new();
    let mut watch = b.watch();
    watch.send(Event::Start);
    b.scene.offline.store(true, Ordering::SeqCst);
    *b.scene.script.borrow_mut() = vec![Err(OFFLINE), Err(OFFLINE)];
    watch.send(Event::Tick);
    assert_eq!(watch.state(), FsmState::Waiting, "a failed look backs off");
    assert_eq!(
        b.record().last_error,
        None,
        "once, just after a wake, is not news"
    );
    after_the_pause(&b, &mut watch);
    assert_eq!(b.record().last_error, None);
    after_the_pause(&b, &mut watch);
    let said = b.record().last_error.unwrap();
    assert!(said.contains("Google Drive cannot be reached"), "{said}");
    assert!(!said.contains("http"), "{said}");
    b.scene.offline.store(false, Ordering::SeqCst);
    after_the_pause(&b, &mut watch);
    assert_eq!(watch.state(), FsmState::Idle);
    assert_eq!(b.record().fsm.rejected, 0);
}

#[test]
fn a_watch_started_offline_connects_once_there_is_an_answer() {
    let b = Bench::new();
    b.scene.offline.store(true, Ordering::SeqCst);
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!((watch.state(), b.rounds()), (FsmState::Waiting, 0));
    b.scene.offline.store(false, Ordering::SeqCst);
    after_the_pause(&b, &mut watch);
    assert_eq!((watch.state(), b.rounds()), (FsmState::Idle, 1));
    assert!(b.record().page_token.is_some());
}

#[test]
fn a_backoff_survives_a_restart_of_the_watch() {
    let b = Bench::new();
    *b.scene.script.borrow_mut() = vec![failure()];
    b.watch().send(Event::Start);
    let again = b.watch();
    assert_eq!(again.state(), FsmState::Waiting);
    assert_eq!(again.next_wake_ms(TICK_MS), Some(30_000));
}

#[test]
fn a_refused_sign_in_stops_the_asking_and_says_so_until_sync_on_runs_again() {
    let b = Bench::new();
    b.scene.signed_in.set(false);
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(watch.state(), FsmState::SignedOut);
    assert_eq!(b.rounds(), 0);
    assert_eq!(b.record().last_error.as_deref(), Some(SIGNED_OUT_MESSAGE));
    watch.send(Event::Tick);
    assert_eq!(watch.state(), FsmState::SignedOut);
    assert_eq!(watch.next_wake_ms(TICK_MS), Some(SIGNED_OUT_POLL_MS));
    // `sync on` again: a new session and a working sign-in.
    b.scene.signed_in.set(true);
    state::update(&b.m.home, "host", |s| s.session = Some("s2".into())).unwrap();
    let record = b.record();
    assert!(matches!(watch.event_of_wake(&record), Event::Start));
    watch.send(Event::Start);
    assert_eq!(watch.state(), FsmState::Idle);
}

#[test]
fn google_refusing_the_refresh_token_in_a_round_signs_the_watch_out() {
    let b = Bench::new();
    *b.scene.script.borrow_mut() = vec![Err(SyncError::SignedOut("invalid_grant".into()))];
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(watch.state(), FsmState::SignedOut);
    assert_eq!(b.record().fsm.state, FsmState::SignedOut);
}

#[test]
fn turning_sync_off_ends_the_watch_and_it_never_overwrites_what_off_wrote() {
    let b = Bench::new();
    let mut watch = b.watch();
    watch.send(Event::Start);
    // `sync off` runs in another process: new machine id, session gone, state off.
    state::update(&b.m.home, "host", |s| s.reset("fresh-id".into())).unwrap();
    let record = b.record();
    assert!(matches!(watch.event_of_wake(&record), Event::SignOff));
    watch.send(Event::SignOff);
    assert!(watch.stopped());
    assert_eq!(watch.state(), FsmState::Off);
    assert_eq!(watch.next_wake_ms(TICK_MS), None);
    let after = b.record();
    assert_eq!(
        (after.machine.as_str(), after.session.as_deref()),
        ("fresh-id", None)
    );
}

#[test]
fn an_event_that_cannot_happen_is_counted_and_ignored() {
    let b = Bench::new();
    let mut watch = b.watch();
    watch.send(Event::Start);
    watch.send(Event::Deadline);
    watch.send(Event::RoundOk(Box::new(Done {
        outcome: Outcome::default(),
        pending_before: vec![],
    })));
    assert_eq!(watch.state(), FsmState::Idle);
    assert_eq!(b.record().fsm.rejected, 2);
}

#[test]
fn the_wake_depends_on_where_the_watch_rests() {
    let b = Bench::new();
    let mut watch = b.watch();
    assert_eq!(watch.next_wake_ms(TICK_MS), Some(30_000), "idle");
    *b.scene.script.borrow_mut() = vec![failure()];
    watch.send(Event::Start);
    assert_eq!(
        watch.next_wake_ms(TICK_MS),
        Some(30_000),
        "waiting: until the deadline"
    );
    b.scene.now.set(b.scene.now.get() + 10_000);
    assert_eq!(watch.next_wake_ms(TICK_MS), Some(20_000));
    b.scene.now.set(b.scene.now.get() + 100_000);
    assert_eq!(watch.next_wake_ms(TICK_MS), Some(0));
}

#[test]
fn a_new_join_request_is_announced_once_and_a_push_does_not_start_another_round() {
    let b = Bench::new();
    let request = json!({ "machine": "m2", "label": "Laptop", "code": "123456", "at": 1 });
    let pushed = Outcome {
        pushed: vec!["router".into()],
        pending: vec![request.clone()],
        ..Outcome::default()
    };
    *b.scene.script.borrow_mut() = vec![Ok(pushed.clone()), Ok(pushed)];
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(
        *b.scene.notified.borrow(),
        [("Laptop".to_owned(), "123456".to_owned())]
    );
    assert_eq!(
        b.rounds(),
        1,
        "the machine's own files in the change feed are not a change"
    );
    // The same request still waiting at the next round is not announced again.
    state::update(&b.m.home, "host", |s| s.pending = vec![request]).unwrap();
    b.drive.plant("journal-other.json", "{}");
    watch.send(Event::Tick);
    assert_eq!(b.scene.notified.borrow().len(), 1);
}

#[test]
fn a_foreign_file_that_landed_during_a_round_is_one_more_round_but_the_machines_own_is_not() {
    let b = Bench::new();
    let (own, other) = (Arc::clone(&b.drive), Arc::clone(&b.drive));
    let machine = b.record().machine;
    let pushed = || {
        Ok(Outcome {
            pushed: vec!["router".into()],
            ..Outcome::default()
        })
    };
    // A round that pushes while another machine writes its journal: the push is not a change, theirs is.
    *b.scene.during.borrow_mut() = Some(Box::new(move || {
        own.plant(&format!("journal-{machine}.json"), "{}")
    }));
    *b.scene.script.borrow_mut() = vec![pushed()];
    let mut watch = b.watch();
    watch.send(Event::Start);
    assert_eq!(
        b.rounds(),
        1,
        "the machine's own journal changing is its own push"
    );
    *b.scene.during.borrow_mut() = Some(Box::new(move || {
        other.plant("journal-someone-else.json", "{}")
    }));
    *b.scene.script.borrow_mut() = vec![pushed()];
    watch.send(Event::Tick);
    assert_eq!(b.rounds(), 1, "nothing changed before this tick");
    b.drive.plant("device-x.json", "{}");
    watch.send(Event::Tick);
    assert_eq!(
        b.rounds(),
        3,
        "a round for the change, and one more for the file that landed during it"
    );
}

#[test]
fn the_fingerprint_is_the_times_of_the_files_a_local_change_writes() {
    let m = machine();
    let none = local_fingerprint(&m.home, &m.env);
    let (times, rest) = none.split_once(",c").unwrap();
    assert_eq!(times, "0,0,0");
    let (config, addresses) = rest.split_once(",a").unwrap();
    assert!(!addresses.contains("127.0.0.1"), "{addresses}");
    assert_eq!(
        config.len(),
        16,
        "a digest of the configuration's times follows"
    );
    std::fs::write(m.home.route_table(), "{}").unwrap();
    let one = local_fingerprint(&m.home, &m.env);
    assert!(
        one.starts_with("0,0,") && !one.starts_with("0,0,0,"),
        "{one}"
    );
    // A change to the synced configuration moves it too.
    let claude = crate::sync::config::paths::claude_dir(&m.env);
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join("CLAUDE.md"), "rules\n").unwrap();
    let two = local_fingerprint(&m.home, &m.env);
    assert!(!two.contains(config));
    // So does another way to dial this machine.
    std::fs::write(m.home.root().join("settings"), "CDECK_LISTEN_NAMES=a.b\n").unwrap();
    assert!(local_fingerprint(&m.home, &m.env).contains("a.b"));
}
