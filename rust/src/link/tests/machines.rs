//! Several machines and one deck: each with its own home, daemon and key, in one fleet, and dialled
//! through relays that a test can cut.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};

use crate::accounts::record;
use crate::fleet::entries::{Entries, Key, Kind};
use crate::fleet::keys::Keys;
use crate::fleet::members::Member;
use crate::fleet::store::{Sealed, Store};
use crate::link::tests::told::{first, stream};
use crate::link::{API, Links, Pace};
use crate::model::api::Ctx;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::router_state::{RouterState, hostname};
use crate::model::store::write_atomic;
use crate::router::server::Router;
use crate::router::tests::deck_contract::{Machine, TOKEN, is, kinds, model};
use crate::session::block::Block;
use crate::session::talk::Talk;

pub(super) const QUICK: Pace = Pace {
    first: Duration::from_millis(50),
    most: Duration::from_millis(200),
    offer: Duration::from_millis(150),
    look: Duration::from_millis(30),
    gap: Duration::from_millis(50),
    silent: Duration::from_millis(600),
    gather: Duration::from_millis(50),
    quiet: Duration::from_millis(50),
    again: Duration::from_millis(200),
    knock: Duration::from_millis(60_000),
};

/// A way to a daemon that can be cut and mended.
pub(super) struct Relay {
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

    pub(super) async fn cut(&self) {
        let running = self.running.lock().unwrap().take().unwrap();
        running.abort();
        let _ = running.await;
    }

    pub(super) async fn mend(&self) {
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

pub(super) struct Joined {
    pub(super) machine: Machine,
    pub(super) relay: Relay,
    pub(super) home: Home,
}

impl Joined {
    /// A machine alone in a fleet of its own; `is_reachable`: whether others can dial it.
    pub(super) async fn new(is_reachable: bool) -> Self {
        Self::at(is_reachable, QUICK).await
    }

    async fn at(is_reachable: bool, pace: Pace) -> Self {
        Self::with(model(), (is_reachable, pace), &[]).await
    }

    /// The same, where the model at `model` does the work, with `more` in its environment.
    pub(super) async fn with(
        model: String,
        (is_reachable, pace): (bool, Pace),
        more: &[(&str, &str)],
    ) -> Self {
        let mut made = None;
        let machine = Machine::linked(model, |home, port| {
            let usual = [
                ("HOME", home.root().parent().unwrap().to_str().unwrap()),
                ("CDECK_HOME", home.root().to_str().unwrap()),
                ("CDECK_NO_KEYCHAIN", "1"),
                ("USER", "tester"),
            ];
            let env = Env::from_pairs(usual.into_iter().chain(more.iter().copied()));
            let relay = Relay::to(port);
            std::fs::create_dir_all(home.root()).unwrap();
            let settings = if is_reachable {
                "CDECK_LISTEN_NAMES=127.0.0.1\n"
            } else {
                "CDECK_LISTEN=local\n"
            };
            std::fs::write(home.root().join("settings"), settings).unwrap();
            write_state(home, relay.port);
            made = Some((relay, home.clone()));
            Some(Arc::new(Links::new(home.clone(), env, pace)))
        })
        .await;
        let (relay, home) = made.unwrap();
        Self {
            machine,
            relay,
            home,
        }
    }

    pub(super) fn store(&self) -> Store {
        Store::of(&self.home).unwrap()
    }

    /// What `fleet key` says of it.
    fn member(&self) -> Member {
        self.store()
            .held()
            .unwrap()
            .entries
            .member(&self.id())
            .unwrap()
    }

    pub(super) fn write(&self, key: Key, value: Value) {
        self.store().change(|_| vec![(key, Some(value))]).unwrap();
    }

    pub(super) async fn order(&self, what: &str, body: Value) -> (u16, Value) {
        let path = format!("fleet/{what}");
        self.machine.call("POST", &path, TOKEN, &body).await
    }

    /// What it says of its fleet, once that is as `wanted`.
    pub(super) async fn fleet(&self, wanted: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let (_, is) = self.machine.call("GET", "fleet", TOKEN, &Value::Null).await;
            if wanted(&is) {
                return is;
            }
            assert!(Instant::now() < until, "not so in {is:#}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until something is at `key` in its store.
    pub(super) async fn has(&self, key: &Key) {
        let until = Instant::now() + Duration::from_secs(15);
        let is_there = || {
            self.store()
                .held()
                .unwrap()
                .entries
                .get::<Value>(key)
                .is_some()
        };
        while !is_there() {
            assert!(Instant::now() < until, "{key} did not come");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) fn links(&self) -> Arc<Links> {
        Arc::clone(self.machine.router().links.as_ref().unwrap())
    }

    pub(super) fn router_arc(&self) -> Arc<Router> {
        Arc::clone(self.machine.router())
    }

    /// The machine that leads, as this one shows it.
    fn follows(&self) -> Option<String> {
        let all = self.links().machines();
        let mut rows = all["machines"].as_array().unwrap().iter();
        let leader = rows.find(|row| row["leads"] == true)?;
        leader["id"].as_str().map(ToOwned::to_owned)
    }

    pub(super) fn id(&self) -> String {
        Keys::of(&self.home).unwrap().id
    }

    /// The other machine's row in this one's list, once it is as `wanted`.
    pub(super) async fn sees(&self, other: &str, wanted: impl Fn(&Value) -> bool) -> Value {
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

/// Name the daemon's own port to the fleet, and not that of the relay before it.
pub(super) fn dial_itself(at: &Joined) {
    let (_, port) = at.machine.url.rsplit_once(':').unwrap();
    let port = port.parse().unwrap();
    write_state(&at.home, port);
    let member = Member {
        port,
        ..at.member()
    };
    at.write(Kind::Member.of(at.id()), json!(member));
}

fn claude_file(at: &Joined, name: &str) -> PathBuf {
    let home = at.home.root().parent().unwrap();
    home.join(".claude").join(name)
}

/// Write a file of Claude Code on the machine `at`.
pub(super) fn edits(at: &Joined, name: &str, text: &str) {
    write_atomic(&claude_file(at, name), text.as_bytes(), 0o644).unwrap();
}

/// Wait until such a file has `text` in it there, or is not there.
pub(super) async fn reads(at: &Joined, name: &str, text: Option<&str>) {
    let file = claude_file(at, name);
    let until = Instant::now() + Duration::from_secs(20);
    while std::fs::read_to_string(&file).ok().as_deref() != text {
        let said = at.links().state().files.said();
        assert!(Instant::now() < until, "{name} is not so: {said:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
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

pub(super) fn is_up(row: &Value) -> bool {
    row["up"] == true && !row["seen_ms"].is_null()
}

/// Two machines in one fleet, the second brought in as `cdeck fleet add` does it.
pub(super) async fn two(second_is_reachable: bool) -> (Joined, Joined) {
    let (a, b) = tokio::join!(Joined::new(true), Joined::new(second_is_reachable));
    bring_in(&a, &b).await;
    (a, b)
}

pub(super) async fn bring_in(a: &Joined, b: &Joined) {
    a.fleet(|is| is["leader"] == json!(a.id())).await;
    b.fleet(|is| is["name"].is_string()).await;
    let (status, given) = a.order("add", json!({ "member": b.member() })).await;
    assert_eq!(status, 200, "{given}");
    let by = serde_json::from_value(given["by"].clone()).unwrap();
    let sealed = Sealed::from_text(&given).unwrap();
    let joined = b.store().join(&sealed, &by, Entries::brought_to);
    joined.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_team_on_another_machine_is_led_from_here() {
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    let at = |path: &str| format!("at/{there}/{path}");

    let changes = stream(&a, &at("events")).await;
    let open = json!({"id": "t1", "ground": {"is": "known", "project": b.machine.work()}, "harness": "native"});
    let (status, shown) = a.machine.call("POST", &at("sessions"), TOKEN, &open).await;
    assert_eq!(status, 200, "{shown}");
    // What changes there is told here while it does.
    let is_it = |told: &Value| told["kind"] == "session" && told["id"] == "t1";
    first(changes, is_it).await;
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
    assert_eq!(row["label"], json!(hostname()));
    assert_eq!(row["is"]["teams"][0]["opened"]["id"], "t1");
    let where_it_is = &row["is"]["teams"][0]["at"];
    assert_eq!(
        (
            &where_it_is["id"],
            &where_it_is["label"],
            &where_it_is["up"]
        ),
        (&json!(there), &json!(hostname()), &json!(true))
    );
    assert_eq!(row["is"]["api"], API);
    let (_, here) = a.machine.call("GET", "sessions", TOKEN, &Value::Null).await;
    assert_eq!(here["teams"], json!([]), "it lives there alone");
    // This machine under its own name is the same as without one.
    let own = format!("at/{}/sessions", a.id());
    let (status, _) = a.machine.call("GET", &own, TOKEN, &Value::Null).await;
    assert_eq!(status, 200);
    for (method, path) in [
        ("GET", "profiles"),
        ("GET", "overview"),
        ("POST", "setup/restart"),
        ("POST", "sessions/t1/code"),
        ("GET", "at/studio/sessions"),
        ("GET", "machines"),
        ("GET", "fleet"),
        ("POST", "fleet/remove"),
        ("POST", "fleet/knocks/nobody"),
        ("GET", "inbox"),
        ("GET", "inbox/t1"),
        ("GET", "inbox/search?q=here"),
        ("POST", "inbox/t1"),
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
async fn an_account_that_one_machine_adds_or_removes_is_on_the_other_or_gone() {
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    let work = |of: &Joined| {
        let (registry, _) = Registry::read(&of.home.registry(), of.home.root());
        registry.get("work").cloned()
    };
    let until = |is_there: bool| {
        let (a, b) = (&a, &b);
        async move {
            let until = Instant::now() + Duration::from_secs(15);
            while work(a).is_some() != is_there || work(b).is_some() != is_there {
                assert!(Instant::now() < until, "{:?}, {:?}", work(a), work(b));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    let record = json!({ "provider": "zai", "label": "mine" });
    let ctx = Ctx {
        home: &b.home,
        env: &b.links().env,
        emit: &|_| {},
    };
    record::hold(&ctx, "work", record.as_object().unwrap()).unwrap();
    until(true).await;
    // It is made first, and then gets what else there is to it.
    let is_whole = || work(&a).is_some_and(|work| work.label.as_deref() == Some("mine"));
    let limit = Instant::now() + Duration::from_secs(15);
    while !is_whole() {
        assert!(Instant::now() < limit, "{:?}", work(&a));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The other one's daemon says it to its surfaces, and removes it everywhere.
    Registry::default().write(&a.home.registry()).unwrap();
    until(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_edited_or_deleted_on_one_machine_is_so_on_the_other() {
    let (a, b) = two(true).await;
    edits(&a, "history.jsonl", "of this machine");
    a.sees(&b.id(), is_up).await;
    edits(&b, "skills/plan/SKILL.md", "Ask why.");
    reads(&a, "skills/plan/SKILL.md", Some("Ask why.")).await;
    edits(&a, "skills/plan/SKILL.md", "Ask why first.");
    reads(&b, "skills/plan/SKILL.md", Some("Ask why first.")).await;
    // One request for each file, and several messages for a large one.
    let large = "x".repeat(3 << 20);
    edits(&b, "skills/plan/large.txt", &large);
    reads(&a, "skills/plan/large.txt", Some(&large)).await;
    std::fs::remove_file(
        a.home
            .root()
            .parent()
            .unwrap()
            .join(".claude/skills/plan/SKILL.md"),
    )
    .unwrap();
    reads(&b, "skills/plan/SKILL.md", None).await;
    reads(&b, "history.jsonl", None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_machine_leads_and_another_takes_over_when_it_is_cut_off_or_says_goodbye() {
    let (a, b) = two(true).await;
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
    let (a, b) = two(false).await;
    let there = b.id();
    b.sees(&there, |row| row["up"] == true).await;
    assert_eq!(b.member().addresses, Vec::<String>::new());
    a.sees(&there, is_up).await;
    let open = json!({"id": "t1", "ground": {"is": "known", "project": b.machine.work()}, "harness": "native"});
    let path = format!("at/{there}/sessions");
    let (status, shown) = a.machine.call("POST", &path, TOKEN, &open).await;
    assert_eq!(status, 200, "{shown}");
    b.sees(&a.id(), is_up).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_is_cut_off_is_shown_with_its_age_and_comes_back() {
    let (a, b) = two(true).await;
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
    assert!(
        why["error"].as_str().unwrap().contains("does not answer"),
        "{why}"
    );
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
    let (a, b) = two(true).await;
    let (there, its_key) = (b.id(), b.member());
    a.sees(&there, is_up).await;
    b.sees(&a.id(), is_up).await;
    let (status, _) = a.order("remove", json!({ "name": "nobody" })).await;
    assert_eq!(status, 404);
    let (status, _) = a.order("remove", json!({ "name": a.id() })).await;
    assert_eq!(status, 400, "it leaves");
    let (status, removed) = a.order("remove", json!({ "name": there })).await;
    assert_eq!((status, &removed["removed"]), (200, &json!(hostname())));
    let (_, all) = a.machine.call("GET", "machines", TOKEN, &Value::Null).await;
    assert_eq!(all["machines"].as_array().unwrap().len(), 1, "{all}");
    let path = format!("at/{there}/sessions");
    let (status, _) = a.machine.call("GET", &path, TOKEN, &Value::Null).await;
    assert_eq!(status, 404);

    // It goes on asking with its key, hears that it is out, and starts anew with another.
    let alone = b.fleet(|is| is["taken_out_of"].is_string()).await;
    assert_eq!(alone["machines"], 1, "{alone}");
    assert_ne!(b.id(), there);
    let (status, why) = a.order("add", json!({ "member": its_key })).await;
    assert_eq!(status, 409, "{why}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_leaves_tells_the_others_also_while_it_leads() {
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    let leader = leader_of(&a, &b, |_| true).await;
    let (goes, stays) = if leader == a.id() { (&a, &b) } else { (&b, &a) };
    let (status, left) = goes.order("leave", json!({})).await;
    assert_eq!((status, &left["told"]), (200, &json!(true)), "{left}");
    stays.fleet(|is| is["machines"] == 1).await;
    let alone = goes.fleet(|is| is["machines"] == 1).await;
    assert_ne!(alone["me"], json!(leader));
    goes.fleet(|is| is["leader"] == alone["me"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_made_on_any_machine_is_on_all_and_waits_for_the_line() {
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    leader_of(&a, &b, |_| true).await;
    for (from, to, says) in [(&a, &b, "from a"), (&b, &a, "from b")] {
        let note = json!({ "machine": to.id(), "text": says });
        let (status, done) = from.order("note", note).await;
        assert_eq!(status, 200, "{done}");
        to.sees(&to.id(), |row| row["note"]["text"] == says).await;
    }
    let version = a.fleet(|is| is["waiting"] == 0).await["version"].clone();
    b.fleet(|is| is["version"] == version && is["waiting"] == 0)
        .await;

    tokio::join!(a.relay.cut(), b.relay.cut());
    a.sees(&b.id(), |row| row["up"] == false).await;
    for one in [&a, &b] {
        let note = json!({ "machine": one.id(), "text": "cut off" });
        assert_eq!(one.order("note", note).await.0, 200);
    }
    tokio::join!(a.relay.mend(), b.relay.mend());
    for (one, other) in [(&a, &b), (&b, &a)] {
        let says = |row: &Value| row["note"]["text"] == "cut off";
        one.sees(&one.id(), says).await;
        one.sees(&other.id(), says).await;
    }
}

/// A machine that asks to join, and the one that it asks, which has the fleet `home`.
async fn asks(pace: Pace) -> (Joined, Joined, String) {
    let (asked, asks) = tokio::join!(Joined::at(true, pace), Joined::new(true));
    asked.write(Kind::Name.alone(), json!("home"));
    asked.fleet(|is| is["name"] == "home").await;
    asks.fleet(|is| is["name"].is_string()).await;
    let at = format!("127.0.0.1:{}", asked.relay.port);
    let (status, why) = asks
        .order("join", json!({ "name": "work", "at": at }))
        .await;
    assert_eq!(status, 502, "a fleet of another name: {why}");
    let (status, done) = asks
        .order("join", json!({ "name": "Home", "at": at }))
        .await;
    assert_eq!((status, &done["host"]), (200, &json!(hostname())), "{done}");
    let shown = asks.fleet(|is| is["joining"]["digits"].is_string()).await;
    assert_eq!(shown["joining"]["confirm"], true, "{shown}");
    let knock = asked
        .fleet(|is| is["knocks"][0]["digits"].is_string())
        .await;
    assert_eq!(knock["knocks"][0]["digits"], shown["joining"]["digits"]);
    assert_eq!(knock["knocks"][0]["id"], json!(asks.id()));
    let knock = format!("knocks/{}", asks.id());
    (asked, asks, knock)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_joins_when_it_is_accepted_there_and_confirmed_here() {
    let (asked, asks, knock) = asks(QUICK).await;
    asks.write(Kind::Var.of("MINE"), json!("1"));
    let (status, _) = asked.order(&knock, json!({ "accept": true })).await;
    assert_eq!(status, 200);
    // Whoever is accepted has not confirmed yet, and takes nothing.
    asked.fleet(|is| is["machines"] == 2).await;
    assert_eq!(asks.fleet(|_| true).await["machines"], 1);
    let (status, _) = asks.order("confirm", json!({ "yes": true })).await;
    assert_eq!(status, 200);
    let is_in = asks.fleet(|is| is["joining"]["stage"] == "in").await;
    assert_eq!(
        (&is_in["name"], &is_in["machines"]),
        (&json!("home"), &json!(2))
    );
    asked.sees(&asks.id(), is_up).await;
    asks.sees(&asked.id(), is_up).await;
    asked.fleet(|is| is["knocks"] == json!([])).await;
    // What it had itself came along.
    asks.fleet(|is| is["waiting"] == 0).await;
    asked.has(&Kind::Var.of("MINE")).await;
    let (status, why) = asks.order("join", json!({ "name": "work" })).await;
    assert_eq!(status, 409, "{why}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_machine_that_is_refused_or_finds_other_digits_takes_nothing() {
    let failed = |is: &Value| is["joining"]["stage"] == "failed";
    let (asked, asking, knock) = asks(QUICK).await;
    assert_eq!(asked.order(&knock, json!({ "accept": false })).await.0, 200);
    let is = asking.fleet(failed).await;
    assert!(
        is["joining"]["why"].as_str().unwrap().contains("refused"),
        "{is}"
    );
    assert_eq!(is["machines"], 1);
    assert_eq!(asked.order(&knock, json!({ "accept": true })).await.0, 404);

    let (asked, asking, knock) = asks(QUICK).await;
    assert_eq!(
        asking.order("confirm", json!({ "yes": false })).await.0,
        200
    );
    let is = asking.fleet(failed).await;
    assert_eq!(is["machines"], 1, "{is}");
    asked.fleet(|is| is["knocks"] == json!([])).await;
    assert_eq!(asked.order(&knock, json!({ "accept": true })).await.0, 404);

    let soon = Pace {
        knock: Duration::from_millis(700),
        ..QUICK
    };
    let (asked, asking, _) = asks(soon).await;
    asking.fleet(failed).await;
    assert_eq!(
        asked.fleet(|is| is["knocks"] == json!([])).await["machines"],
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_the_store_does_not_name_gets_no_line_either_way() {
    let (a, stranger) = tokio::join!(Joined::new(true), Joined::new(true));
    // Another machine sits at the address of the one that is meant.
    let elsewhere = tempfile::tempdir().unwrap();
    let keys = Keys::of(&Home::at(elsewhere.path())).unwrap();
    let mut meant = Member::first(&keys, "meant".to_owned(), 1);
    (meant.addresses, meant.port) = (vec!["127.0.0.1".to_owned()], stranger.relay.port);
    a.write(Kind::Member.of(&*keys.id), json!(meant));
    // And knows this one, which does not know it.
    a.sees(&a.id(), |_| true).await;
    stranger.write(Kind::Member.of(a.id()), json!(a.member()));
    let not = |row: &Value| row["up"] == false && row["why"].is_string();
    let row = a.sees(&keys.id, not).await;
    assert_eq!(row["seen_ms"], Value::Null, "{row}");
    let row = stranger.sees(&a.id(), not).await;
    assert_eq!(row["seen_ms"], Value::Null, "{row}");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_team_does_on_another_machine_is_told_here_within_seconds() {
    let (a, b) = two(true).await;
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
    let (a, b) = two(true).await;
    let there = b.id();
    a.sees(&there, is_up).await;
    let person = |one: &Joined| one.home.root().parent().unwrap().to_owned();
    repository(&person(&a));
    let shop = person(&a).join("work/shop");
    git_in(&shop, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
    let start = async |on: &Joined, id: &str, folder: Value, at: &str| {
        let open = json!({"id": id, "ground": {"is": "known", "project": folder}, "at": at, "harness": "native"});
        on.machine.call("POST", "start", TOKEN, &open).await
    };

    let (status, shown) = start(&a, "t1", json!(shop), &there).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["at"], json!({"id": there, "label": hostname()}));
    let note = shown["note"].as_str().unwrap();
    assert!(
        note.starts_with(&hostname()) && note.contains("1 commit"),
        "{note}"
    );
    let cloned = person(&b).join("work/shop");
    assert_eq!(shown["opened"]["cwd"], json!(cloned));
    assert!(cloned.join("web/a.txt").is_file());
    let (status, shown) = start(&a, "t2", json!(shop.join("web")), &there).await;
    assert_eq!(status, 200, "{shown}");
    let web = shown["opened"]["cwd"].as_str().unwrap();
    assert!(web.ends_with("work/shop/web"), "{web}");

    // A terminal opens it there and goes on with it there. It dials the daemon itself, not the
    // relay that other machines come through.
    write_state(&a.home, a.relay.to);
    let (home, folder, at) = (a.home.clone(), shop.clone(), there.clone());
    let told = crate::model::pool::begin(move || {
        let open =
            json!({"ground": {"is": "known", "project": folder}, "at": at, "harness": "native"});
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
    let (status, why) = start(&a, "t5", json!(notes), &there).await;
    assert_eq!(status, 400, "{why}");
    assert!(why["hint"].as_str().unwrap().contains("no remote"), "{why}");
    let (status, _) = start(&a, "t6", json!(notes), "nobody").await;
    assert_eq!(status, 404);
    // Once it has looked at itself, which its probes make a matter of seconds.
    a.sees(&a.id(), |row| row["is"]["api"].is_u64()).await;
    let (_, all) = a.machine.call("GET", "machines", TOKEN, &Value::Null).await;
    assert!(all["most_room"].is_string(), "{all}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_is_put_where_its_ground_can_be_made_or_found() {
    use crate::router::sessions::projects::tests::repository;
    let (a, b) = two(true).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    let person = |one: &Joined| one.home.root().parent().unwrap().to_owned();
    let url = repository(&person(&a));
    std::fs::create_dir(person(&a).join("notes")).unwrap();
    let start = async |on: &Joined, id: &str, ground: Value, at: &str| {
        let open = json!({"id": id, "ground": ground, "at": at, "harness": "native"});
        on.machine.call("POST", "start", TOKEN, &open).await
    };
    let known = |project: &str| json!({"is": "known", "project": project});
    for (id, folder) in [("t1", "~/work/shop"), ("t2", "~/notes")] {
        let (status, shown) = start(&a, id, known(folder), "").await;
        assert_eq!(status, 200, "{shown}");
    }

    // By its name alone, from a machine that does not have it.
    let (status, shown) = start(&b, "t3", known("notes"), "any").await;
    assert_eq!(
        (status, &shown["at"]["id"]),
        (200, &json!(a.id())),
        "{shown}"
    );
    let (status, shown) = start(&b, "t4", known("shop"), "").await;
    assert_eq!(status, 200, "{shown}");
    assert!(person(&b).join("work/shop/web/a.txt").is_file());
    let (status, why) = start(&b, "t5", known("nothing"), "any").await;
    assert_eq!(status, 404, "{why}");

    // By its address, which another folder has already.
    let address = json!({"is": "address", "address": url});
    let (status, shown) = start(&a, "t6", address, "").await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(
        shown["opened"]["cwd"],
        json!(person(&a).join("work/shop")),
        "it is not fetched twice"
    );

    // What is new is made where it can be, and told.
    let repository = json!({"owner": "den", "name": "tides"});
    let fresh =
        json!({"is": "folder", "folder": "~/code/tides", "fresh": true, "repository": repository});
    let (status, why) = start(&a, "t7", fresh, "any").await;
    assert_eq!(status, 409, "nobody is signed in to GitHub there: {why}");
    let (status, shown) = start(&a, "t8", json!({"is": "none", "called": "The coast"}), "").await;
    assert_eq!(status, 200, "{shown}");
    let opened = &shown["opened"];
    let (cwd, why) = (&opened["cwd"], &opened["laid"]["failed"]["why"]);
    assert!(cwd.as_str().unwrap().contains("cdeck/the-coast-"), "{cwd}");
    let why = why.as_str().unwrap();
    assert!(
        why.contains("no git"),
        "the daemon of this test finds none: {why}"
    );
    let all = a
        .machine
        .call("GET", "sessions", TOKEN, &Value::Null)
        .await
        .1;
    let called = |id: &str| {
        let rows = all["teams"].as_array().or_else(|| all.as_array()).unwrap();
        let row = rows.iter().find(|row| row["opened"]["id"] == id).unwrap();
        row["project"].clone()
    };
    assert_eq!((called("t2"), called("t8")), (json!("notes"), Value::Null));
    let path = "folder?at=~/code/tides";
    let (status, place) = b
        .machine
        .call("GET", &format!("at/{}/{path}", a.id()), TOKEN, &Value::Null)
        .await;
    assert_eq!((status, &place["is"]), (200, &json!("free")), "{place}");
}
