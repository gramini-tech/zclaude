//! Several machines and one deck: each with its own home, daemon and key, made known to each
//! other by rounds of sync on one vault, and dialled through relays that a test can cut.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};

use super::deck_contract::{Machine, TOKEN, is, kinds, model};
use crate::link::book::{Book, Here, exchange, names_of, path, was_removed};
use crate::link::{Links, Pace};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::router_state::{RouterState, hostname};
use crate::session::block::Block;
use crate::session::talk::Talk;
use crate::sync::crypto::{create_device_key, encode_key, seal};
use crate::sync::drive::Drive as _;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::error::SyncError;
use crate::sync::ops;
use crate::sync::secrets::{Secret, Secrets};
use crate::sync::state;

const KEY: [u8; 32] = [7; 32];
const QUICK: Pace = Pace {
    first_ms: 50,
    most_ms: 200,
    offer_ms: 150,
    look_ms: 30,
    gap_ms: 50,
    silent_ms: 600,
};

/// A way to a daemon that can be cut and mended.
struct Relay {
    port: u16,
    to: u16,
    running: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Relay {
    fn over(listener: TcpListener, to: u16) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut carried = tokio::task::JoinSet::new();
            loop {
                let (mut from, _) = listener.accept().await.unwrap();
                carried.spawn(async move {
                    let mut there = TcpStream::connect(("127.0.0.1", to)).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut there).await;
                });
            }
        })
    }

    fn to(to: u16) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let listener = TcpListener::from_std(listener).unwrap();
        let running = Mutex::new(Some(Self::over(listener, to)));
        Self { port, to, running }
    }

    async fn cut(&self) {
        let running = self.running.lock().unwrap().take().unwrap();
        running.abort();
        let _ = running.await;
    }

    async fn mend(&self) {
        let listener = TcpListener::bind(("127.0.0.1", self.port)).await.unwrap();
        *self.running.lock().unwrap() = Some(Self::over(listener, self.to));
    }
}

fn write_state(home: &Home, port: u16) {
    let state = RouterState {
        pid: std::process::id(),
        port,
        token: TOKEN.into(),
        host: hostname(),
        started_at_ms: 1,
    };
    state.write(home).unwrap();
}

struct Joined {
    machine: Machine,
    relay: Relay,
    home: Home,
    env: Env,
}

impl Joined {
    /// A machine that is in the vault; `is_reachable`: whether others can dial it.
    async fn new(label: &str, is_reachable: bool) -> Self {
        let mut made = None;
        let machine = Machine::linked(model(), |home, port| {
            let env = Env::from_pairs([
                ("HOME", home.root().parent().unwrap().to_str().unwrap()),
                ("CDECK_HOME", home.root().to_str().unwrap()),
                ("CDECK_NO_KEYCHAIN", "1"),
                ("USER", "tester"),
            ]);
            let relay = Relay::to(port);
            std::fs::create_dir_all(home.root()).unwrap();
            let settings = if is_reachable {
                "CDECK_LISTEN_NAMES=127.0.0.1\n"
            } else {
                "CDECK_LISTEN=local\n"
            };
            std::fs::write(home.root().join("settings"), settings).unwrap();
            write_state(home, relay.port);
            let secrets = Secrets { home, env: &env };
            secrets.write(Secret::Vault, &encode_key(&KEY)).unwrap();
            state::update(home, label, |s| s.fsm.state = state::FsmState::Idle).unwrap();
            let links = Links::new(home.clone(), env.clone(), QUICK);
            made = Some((relay, home.clone(), env));
            Some(Arc::new(links))
        })
        .await;
        let (relay, home, env) = made.unwrap();
        Self {
            machine,
            relay,
            home,
            env,
        }
    }

    fn round(&self, drive: &MemoryDrive) -> Result<(), SyncError> {
        ops::round_on(drive, &self.home, &self.env).map(|_| ())
    }

    fn links(&self) -> &Links {
        self.machine.router().links.as_ref().unwrap()
    }

    /// The machine that leads, as this one shows it.
    fn follows(&self) -> Option<String> {
        let all = self.links().machines();
        let mut rows = all["machines"].as_array().unwrap().iter();
        let leader = rows.find(|row| row["leads"] == true)?;
        leader["id"].as_str().map(ToOwned::to_owned)
    }

    fn id(&self) -> String {
        state::read(&self.home, "").unwrap().machine
    }

    /// The other machine's row in this one's list, once it is as `wanted`.
    async fn sees(&self, other: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let (status, all) = self
                .machine
                .call("GET", "machines", TOKEN, &Value::Null)
                .await;
            assert_eq!(status, 200, "{all}");
            let row = all["machines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == other);
            if let Some(row) = row.filter(|row| wanted(row)) {
                return row.clone();
            }
            assert!(Instant::now() < until, "{other} is not so in {all:#}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The machine that both of them say leads, once they say the same and it is as `wanted`.
async fn leader_of(a: &Joined, b: &Joined, wanted: impl Fn(&str) -> bool) -> String {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let (by_a, by_b) = (a.follows(), b.follows());
        if by_a == by_b
            && let Some(leader) = by_a.clone().filter(|id| wanted(id))
        {
            return leader;
        }
        assert!(Instant::now() < until, "{by_a:?} and {by_b:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_up(row: &Value) -> bool {
    row["up"] == true && !row["seen_ms"].is_null()
}

/// Two machines that know each other.
async fn two(second_is_reachable: bool) -> (MemoryDrive, Joined, Joined) {
    let drive = MemoryDrive::new();
    let (a, b) = tokio::join!(
        Joined::new("studio", true),
        Joined::new("lab", second_is_reachable)
    );
    a.round(&drive).unwrap();
    b.round(&drive).unwrap();
    a.round(&drive).unwrap();
    (drive, a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_team_on_another_machine_is_led_from_here() {
    let (_drive, a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    let at = |path: &str| format!("at/{there}/{path}");

    let open = json!({"id": "t1", "cwd": b.machine.work(), "harness": "native"});
    let (status, shown) = a.machine.call("POST", &at("sessions"), TOKEN, &open).await;
    assert_eq!(status, 200, "{shown}");
    let say = json!({"id": "p1", "at": "deck", "do": "say",
        "content": [{"kind": "text", "text": "What is here?"}]});
    let (status, said) = a
        .machine
        .call("POST", &at("sessions/t1/orders"), TOKEN, &say)
        .await;
    assert_eq!(status, 200, "{said}");
    // The one log, read there and read from here, also from the middle.
    let own = b.machine.read("t1", 0, is("ended")).await;
    let from_here = a.machine.read_at(&at("sessions/t1"), 0, is("ended")).await;
    assert_eq!(from_here, own);
    let rest = a.machine.read_at(&at("sessions/t1"), 3, is("ended")).await;
    assert_eq!(rest, own[3..]);
    assert_eq!(kinds(&own).last(), Some(&"ended"));

    // The deck here has the team, without asking for it.
    let row = a
        .sees(&there, |row| {
            row["is"]["teams"][0]["now"]["state"] == "idle" && row["is"]["cores"].is_u64()
        })
        .await;
    assert_eq!(row["label"], "lab");
    assert_eq!(row["is"]["teams"][0]["opened"]["id"], "t1");
    let where_it_is = &row["is"]["teams"][0]["at"];
    assert_eq!(
        (
            &where_it_is["id"],
            &where_it_is["label"],
            &where_it_is["up"]
        ),
        (&json!(there), &json!("lab"), &json!(true))
    );
    assert_eq!(row["is"]["api"], crate::link::API);
    let (_, here) = a.machine.call("GET", "sessions", TOKEN, &Value::Null).await;
    assert_eq!(here["teams"], json!([]), "it lives there alone");
    // This machine under its own name is the same as without one.
    let own = format!("at/{}/sessions", a.id());
    let (status, _) = a.machine.call("GET", &own, TOKEN, &Value::Null).await;
    assert_eq!(status, 200);
    let (status, _) = a
        .machine
        .call("GET", "at/lab/sessions/t1", TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 200, "by its label too");

    for (method, path) in [
        ("GET", "profiles"),
        ("GET", "overview"),
        ("POST", "sync/off"),
        ("POST", "sessions/t1/work"),
        ("GET", "at/studio/sessions"),
        ("GET", "machines"),
    ] {
        let (status, body) = a.machine.call(method, &at(path), TOKEN, &json!({})).await;
        assert_eq!(status, 404, "{method} {path}: {body}");
    }
    let (status, _) = a
        .machine
        .call("GET", &at("sessions"), "zcr_wrong", &Value::Null)
        .await;
    assert_eq!(status, 401, "only who may ask this machine reaches another");
    let (status, body) = a
        .machine
        .call("GET", "at/nobody/sessions", TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 404, "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_machine_leads_and_another_takes_over_when_it_is_cut_off_or_says_goodbye() {
    let (_drive, a, b) = two(true).await;
    let (id_a, id_b) = (a.id(), b.id());
    a.sees(&id_b, is_up).await;
    b.sees(&id_a, is_up).await;
    leader_of(&a, &b, |_| true).await;

    // The network in two halves: each leads itself, and one of them leads both again after it.
    tokio::join!(a.relay.cut(), b.relay.cut());
    a.sees(&id_b, |row| row["up"] == false).await;
    a.sees(&id_a, |row| row["leads"] == true).await;
    b.sees(&id_b, |row| row["leads"] == true).await;
    tokio::join!(a.relay.mend(), b.relay.mend());
    a.sees(&id_b, is_up).await;
    b.sees(&id_a, is_up).await;
    let leader = leader_of(&a, &b, |_| true).await;

    let (ends, left) = if leader == id_a { (&a, &b) } else { (&b, &a) };
    ends.links().goodbye().await;
    left.sees(&left.id(), |row| row["leads"] == true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_nobody_can_dial_is_led_over_a_line_that_it_dialled() {
    let (_drive, a, b) = two(false).await;
    let there = b.id();
    let book = Book::read(&a.home).unwrap();
    assert_eq!(book.peers[0].addresses, Vec::<String>::new());
    a.sees(&there, is_up).await;
    let open = json!({"id": "t1", "cwd": b.machine.work(), "harness": "native"});
    let path = format!("at/{there}/sessions");
    let (status, shown) = a.machine.call("POST", &path, TOKEN, &open).await;
    assert_eq!(status, 200, "{shown}");
    b.sees(&a.id(), is_up).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_is_cut_off_is_shown_with_its_age_and_comes_back() {
    let (_drive, a, b) = two(true).await;
    let there = b.id();
    b.machine.open("t1", "native").await;
    let has_team = |row: &Value| is_up(row) && row["is"]["teams"][0]["opened"]["id"] == "t1";
    a.sees(&there, has_team).await;
    b.sees(&a.id(), is_up).await;
    tokio::join!(a.relay.cut(), b.relay.cut());
    let gone = a
        .sees(&there, |row| row["up"] == false && row["why"].is_string())
        .await;
    assert_eq!(gone["is"]["teams"][0]["opened"]["id"], "t1", "{gone}");
    let seen = gone["seen_ms"].as_i64().unwrap();
    let path = format!("at/{there}/sessions/t1");
    let (status, why) = a.machine.call("GET", &path, TOKEN, &Value::Null).await;
    assert!(status >= 500, "one reads on when it is back: {status}");
    assert!(why["error"].as_str().unwrap().starts_with("lab"), "{why}");
    tokio::join!(a.relay.mend(), b.relay.mend());
    a.sees(&there, |row| {
        is_up(row) && row["seen_ms"].as_i64() > Some(seen)
    })
    .await;
    let (status, _) = a.machine.call("GET", &path, TOKEN, &Value::Null).await;
    assert_eq!(status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_machine_is_cut_off_and_leaves_and_is_not_taken_back() {
    let (drive, a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    let its_record = drive.text(&names_of(&there)[0]).unwrap();
    let none = ops::remove_machine_with(&a.home, &drive, &KEY, "nobody").unwrap();
    assert_eq!(none, None);
    assert!(ops::remove_machine_with(&a.home, &drive, &KEY, "studio").is_err());
    let removed = ops::remove_machine_with(&a.home, &drive, &KEY, "LAB").unwrap();
    assert_eq!(removed.as_deref(), Some("lab"));
    // It goes on asking with its key and gets no answer from here.
    b.sees(&a.id(), |row| row["up"] == false).await;
    let (_, all) = a.machine.call("GET", "machines", TOKEN, &Value::Null).await;
    assert_eq!(all["machines"].as_array().unwrap().len(), 1, "{all}");
    let (status, _) = a
        .machine
        .call("GET", "at/lab/sessions", TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 404);

    let round = b.round(&drive);
    assert!(matches!(round, Err(SyncError::Removed)), "{round:?}");
    let record = state::read(&b.home, "").unwrap();
    assert!(!record.is_on() && record.machine != there);
    assert!(!path(&b.home).exists());
    let left: Vec<String> = drive.names();
    assert!(
        !left
            .iter()
            .any(|n| n.contains(&there) && !n.starts_with("journal")),
        "{left:?}"
    );

    // Whoever kept its record and can write to the folder puts it back: its key stays out.
    drive.plant(&names_of(&there)[0], &its_record);
    a.round(&drive).unwrap();
    assert_eq!(Book::read(&a.home).unwrap().peers, []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_the_vault_does_not_name_gets_no_line_either_way() {
    let (_drive, a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    // Another machine sits at the address of the one that is meant.
    let stranger = Joined::new("stranger", true).await;
    let mut book = Book::read(&a.home).unwrap();
    book.peers[0].machine = "other".into();
    book.peers[0].port = stranger.relay.port;
    let write = |home: &Home, book: &Book| {
        crate::model::store::write_json_atomic(&path(home), book, 0o600).unwrap();
    };
    write(&a.home, &book);
    // And knows this one, which does not know it.
    let drive = MemoryDrive::new();
    stranger.round(&drive).unwrap();
    let mut its = Book::read(&stranger.home).unwrap();
    its.peers = vec![book.me.clone()];
    write(&stranger.home, &its);
    let not = |row: &Value| row["up"] == false && row["why"].is_string();
    let row = a.sees("other", not).await;
    assert_eq!(row["seen_ms"], Value::Null, "{row}");
    let row = stranger.sees(&a.id(), not).await;
    assert_eq!(row["seen_ms"], Value::Null, "{row}");
}

#[test]
fn a_record_counts_only_when_this_vault_sealed_it_under_its_own_name() {
    let drive = MemoryDrive::new();
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path());
    let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
    let device = create_device_key().unwrap();
    let round = |machine: &str, key: &[u8; 32], home: &Home, device| {
        let here = Here {
            home,
            env: &env,
            machine,
            label: machine,
            device,
            vault_key: key,
        };
        exchange(&drive, &drive.list().unwrap(), &here, &[]).unwrap();
        Book::read(home).unwrap()
    };
    let (others, forger) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let two = create_device_key().unwrap();
    round("two", &KEY, &Home::at(others.path()), &two);
    round("forged", &[8; 32], &Home::at(forger.path()), &two);
    let real = drive.text("link-two.json").unwrap();
    drive.plant("link-three.json", &real);
    drive.plant("link-four.json", "{}");
    let book = round("one", &KEY, &home, &device);
    let named: Vec<&str> = book.peers.iter().map(|p| p.machine.as_str()).collect();
    assert_eq!(named, ["two"]);
    // Each seal is another text, so one that is the same was not written again.
    let written = drive.text("link-one.json");
    assert_eq!(round("one", &KEY, &home, &device), book);
    assert_eq!(drive.text("link-one.json"), written, "nothing changed");

    // So does a removal: a plain file of that name removes nobody.
    let gone = json!({"machine": "one", "key": null}).to_string();
    let sealed = |name: &str, key: &[u8]| {
        json!({"v": 1, "sealed": seal(key, gone.as_bytes(), name).unwrap().to_value()}).to_string()
    };
    for (text, counts) in [
        (gone.clone(), false),
        (sealed("gone-one.json", &[8; 32]), false),
        (sealed("gone-two.json", &KEY), false),
        (sealed("gone-one.json", &KEY), true),
    ] {
        let drive = MemoryDrive::new();
        drive.plant("gone-one.json", &text);
        let files = drive.list().unwrap();
        assert_eq!(was_removed(&drive, &files, "one", &KEY), counts, "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_team_does_on_another_machine_is_told_here_within_seconds() {
    let (_drive, a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    // A page is open here, and nobody asks for the list of machines meanwhile.
    let page = a.machine.hears();
    b.machine.open("t1", "native").await;
    b.machine.say("t1", "p1", "What is here?").await;
    b.machine.read("t1", 0, is("ended")).await;
    let idle = async |mut page: tokio::sync::broadcast::Receiver<Value>, team: &str| {
        loop {
            let (_, all) = a.machine.call("GET", "machines", TOKEN, &Value::Null).await;
            let rows = all["machines"].as_array().unwrap();
            let lab = rows.iter().find(|row| row["id"] == *there).unwrap();
            let teams = lab["is"]["teams"].as_array().unwrap();
            if teams
                .iter()
                .any(|t| t["opened"]["id"] == team && t["now"]["state"] == "idle")
            {
                return;
            }
            while page.recv().await.unwrap() != json!({"kind": "machine", "machine": there}) {}
        }
    };
    let soon = Duration::from_secs(5);
    let told = tokio::time::timeout(soon, idle(page, "t1")).await;
    told.expect("a page that is open is told");

    // Nobody looks while it works; the page that is opened then is not shown what was before.
    b.machine.open("t2", "native").await;
    b.machine.say("t2", "p1", "What is here?").await;
    b.machine.read("t2", 0, is("ended")).await;
    // Its worker leaves too: nothing that comes later wakes the line.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let told = tokio::time::timeout(soon, idle(a.machine.hears(), "t2")).await;
    told.expect("a page that opens is told");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_team_goes_to_the_machine_that_is_chosen_with_its_project() {
    use crate::router::sessions::projects::tests::{git_in, repository};
    let (_drive, a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    let person = |one: &Joined| one.home.root().parent().unwrap().to_owned();
    repository(&person(&a));
    let shop = person(&a).join("work/shop");
    git_in(&shop, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
    let start = async |on: &Joined, id: &str, folder: Value, at: &str| {
        let open = json!({"id": id, "cwd": folder, "at": at, "harness": "native"});
        on.machine.call("POST", "start", TOKEN, &open).await
    };

    let (status, shown) = start(&a, "t1", json!(shop), "lab").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["at"], json!({"id": there, "label": "lab"}));
    let note = shown["note"].as_str().unwrap();
    assert!(
        note.starts_with("lab") && note.contains("1 commit"),
        "{note}"
    );
    let cloned = person(&b).join("work/shop");
    assert_eq!(shown["opened"]["cwd"], json!(cloned));
    assert!(cloned.join("web/a.txt").is_file());
    let (status, shown) = start(&a, "t2", json!(shop.join("web")), "lab").await;
    assert_eq!(status, 200, "{shown}");
    let web = shown["opened"]["cwd"].as_str().unwrap();
    assert!(web.ends_with("work/shop/web"), "{web}");

    // A terminal opens it there and goes on with it there. It dials the daemon itself, not the
    // relay that other machines come through.
    write_state(&a.home, a.relay.to);
    let (home, folder) = (a.home.clone(), shop.clone());
    let told = crate::model::pool::begin(move || {
        let open = json!({"cwd": folder, "at": "lab", "harness": "native"});
        let first = Talk::open(&home, "terminal", open).unwrap();
        assert!(first.note.as_deref().unwrap().contains("1 commit"));
        let (machine, _) = first
            .name()
            .split_once('/')
            .map(|(m, id)| (m.to_owned(), id.to_owned()))
            .unwrap();
        let mut talk = Talk::resume(&home, "terminal", Some(&machine), first.id).unwrap();
        assert_eq!(talk.waits().unwrap(), None);
        talk.say(&[Block::text("Go.")]).unwrap();
        let mut all = Vec::new();
        talk.follow(&mut |event| {
            all.push(event["event"].clone());
            event["event"] != "ended"
        })
        .unwrap();
        (machine, all)
    });
    let (machine, all) = tokio::time::timeout(Duration::from_secs(20), told)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(machine, there);
    assert!(all.contains(&json!("said")), "{all:?}");

    // From where it is not, by the name it has elsewhere.
    git_in(&shop, &["push", "--quiet", "origin", "main"]);
    let moved = person(&a).join("work/moved");
    std::fs::rename(&shop, &moved).unwrap();
    let (status, shown) = start(&a, "t3", json!("~/work/shop"), "").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["at"], Value::Null, "it is this machine");
    assert!(shop.join("web/a.txt").is_file());

    // What has no remote stays, and says so when it is sent away.
    let notes = person(&a).join("notes");
    std::fs::create_dir(&notes).unwrap();
    let (status, shown) = start(&a, "t4", json!(notes), "any").await;
    assert_eq!((status, &shown["at"]), (200, &Value::Null), "{shown}");
    let (status, why) = start(&a, "t5", json!(notes), "lab").await;
    assert_eq!(status, 400, "{why}");
    assert!(why["hint"].as_str().unwrap().contains("no remote"), "{why}");
    let (status, _) = start(&a, "t6", json!(notes), "nobody").await;
    assert_eq!(status, 404);
    let (_, all) = a.machine.call("GET", "machines", TOKEN, &Value::Null).await;
    assert!(all["most_room"].is_string(), "{all}");
}
