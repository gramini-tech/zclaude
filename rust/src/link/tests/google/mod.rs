//! A fleet that is kept at Google, in the owner's Drive or at their browser deck: its logins are renewed by one
//! machine at a time, and it is picked up from there when none of its machines is on.

mod drive;
mod firestore;
mod world;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use self::world::{Serves, World, answers};
use super::inbox::{is_answered, post};
use super::machines::{Joined, QUICK, bring_in, edits, is_up, reads};
use crate::fleet::entries::{Key, Kind, Login};
use crate::fleet::logins::newer;
use crate::model::pool;
use crate::model::testkit::http_server;
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::model;

/// Where a fleet is kept: the word for it in calls.
type Place = &'static str;
const DRIVE: Place = "drive";
const DECK: Place = "cloud";

/// A machine that knows the Google at `base` and no other.
async fn machine(base: &str) -> Joined {
    let program = format!("{base}/program");
    let more = [("CDECK_GOOGLE_CLIENT_URL", &*program)];
    let machine = Joined::with(model(), (true, QUICK), &more).await;
    machine.fleet(|is| is["leader"].is_string()).await;
    machine
}

/// The address that a sign-in at `place` needs.
fn address(place: Place, base: &str) -> Value {
    (place == DECK).then_some(base).into()
}

/// Sign the fleet of `at` in at `place`.
async fn keeps(at: &Joined, (place, base): (Place, &str), is_anew: bool) -> Value {
    let start = json!({ "step": "start", "address": address(place, base), "passphrase": WORDS,
        "anew": is_anew });
    sign_in(at, place, start).await
}

const WORDS: &str = "correct horse battery";

/// Google, and two machines of one fleet that know of each other.
async fn two() -> (Arc<Mutex<World>>, String, [Joined; 2]) {
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let (a, b) = tokio::join!(machine(&base), machine(&base));
    bring_in(&a, &b).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    (world, base, [a, b])
}

/// A daemon has one sign-in to Google at a time, and all machines of these tests are in one program.
static ONE_SIGNS_IN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Do what a person does in the browser, for the sign-in that `what` begins.
async fn sign_in(at: &Joined, what: &str, body: Value) -> Value {
    let _one = ONE_SIGNS_IN.lock().await;
    let (status, begun) = at.order(what, body).await;
    assert_eq!(status, 200, "{begun}");
    let shown = at.fleet(|is| is["signing"]["url"].is_string()).await;
    let url = shown["signing"]["url"].as_str().unwrap();
    let asked: BTreeMap<_, _> = url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    let back = format!("{}?code=x&state={}", asked["redirect_uri"], asked["state"]);
    let (status, sent) = at
        .order(what, json!({ "step": "code", "code": back }))
        .await;
    assert_eq!(status, 200, "{sent}");
    let mut done = at.fleet(|is| is["signing"]["state"] == "done").await;
    let result = done["signing"]["result"].take();
    assert_eq!(result["ok"], true, "{result}");
    result
}

/// A new machine that picks up the fleet at `place`, which its passphrase opens and nothing else.
async fn picks_up((place, base): (Place, &str)) -> Joined {
    let new = machine(base).await;
    let start = json!({ "step": "start", "address": address(place, base) });
    let there = sign_in(&new, "pick", start).await;
    let fleet = there["fleets"][0]["id"].clone();
    let take = |words: &str| json!({ "step": "take", "fleet": fleet, "passphrase": words });
    assert_eq!(new.order("pick", take("another passphrase")).await.0, 400);
    let (status, taken) = new.order("pick", take(WORDS)).await;
    assert_eq!(status, 200, "{taken}");
    new
}

/// A login of the company at `base` that has more than half of its life behind it.
fn due_at(base: &str) -> Login {
    let now = now_ms();
    Login {
        grant: json!({
            "company": "xai", "accessToken": "a-0", "refreshToken": "r-0", "expiresAtMs": now,
            "clientId": "c", "account": "me", "site": base, "tokenUrl": format!("{base}/token"),
            "apiBase": base,
        }),
        until_ms: now + 1_000_000,
        from_ms: now - 9_000_000,
        sign_in: now,
        renewed: 0,
        claim: None,
        came_by: None,
        ended: None,
    }
}

fn login_at(at: &Joined, key: &Key) -> Login {
    at.store().held().unwrap().entries.get(key).unwrap()
}

/// A later login than `held` for somebody on `at` whose token was refused. There is none as long as `held`
/// itself is not in its file yet, and each request asks anew.
async fn asked_for(at: &Joined, key: &Key, held: &Login) -> Login {
    let limit = Instant::now() + Duration::from_secs(15);
    loop {
        let (home, key, held) = (at.home.clone(), key.clone(), held.clone());
        let later = pool::blocking(move || newer(&home, &key, &held)).await;
        if let Some(later) = later {
            return later;
        }
        assert!(Instant::now() < limit, "no later login");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_machine_at_a_time_renews_a_login_and_a_new_one_picks_the_fleet_up_from_drive() {
    renewed_and_picked_up(DRIVE).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_machine_at_a_time_renews_a_login_and_a_new_one_picks_the_fleet_up_from_a_deck() {
    renewed_and_picked_up(DECK).await;
}

async fn renewed_and_picked_up(place: Place) {
    let (world, base, [a, b]) = two().await;
    let short = json!({ "step": "start", "address": base, "passphrase": "short" });
    assert_eq!(a.order(place, short).await.0, 400);
    let nowhere = json!({ "step": "start", "passphrase": WORDS });
    assert_eq!(a.order(DECK, nowhere).await.0, 400);
    keeps(&a, (place, &base), false).await;

    let held = due_at(&base);
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(held));
    b.has(&key).await;
    a_file_is_kept(&world, &a, &b).await;
    let first = renewed_by_one(&a, &b, &key).await;

    // Cut off from the other one, and its token refused: it renews by itself.
    a.fleet(|is| is["copy"]["kept_ms"].is_i64()).await;
    tokio::join!(a.relay.cut(), b.relay.cut());
    let second = asked_for(&b, &key, &first).await;
    assert_eq!(second.renewed, 2);
    // The other one does not try the token that is used up: it finds the new login there.
    assert_eq!(asked_for(&a, &key, &first).await.grant, second.grant);
    b.fleet(|is| is["copy"]["fault"].is_null()).await;

    a_third_picks_up((place, &base), [&a, &b], (&key, &first)).await;
    is_sealed_and_once(&world.lock().unwrap());
}

/// A file that `a` writes reaches `b`, and is kept at Google.
async fn a_file_is_kept(world: &Mutex<World>, a: &Joined, b: &Joined) {
    edits(b, "history.jsonl", "of this machine");
    edits(a, "CLAUDE.md", "Be brief.");
    reads(b, "CLAUDE.md", Some("Be brief.")).await;
    let is_list =
        |(name, _): &(String, Vec<u8>)| name == "files" || name.starts_with("cdeck-files-");
    let kept = |world: &World| world.files().iter().any(is_list);
    while !kept(&world.lock().unwrap()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Both see that the login is due, again and again, until one of them has renewed it for both.
async fn renewed_by_one(a: &Joined, b: &Joined, key: &Key) -> Login {
    while login_at(a, key).renewed == 0 || login_at(b, key).renewed == 0 {
        let due = |at: &Joined| {
            let (links, router) = (at.links(), at.router_arc());
            async move { links.renew_the_due(&router).await }
        };
        tokio::join!(due(a), due(b));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let first = login_at(b, key);
    assert_eq!(first, login_at(a, key));
    assert_eq!(
        (first.renewed, &first.grant["accessToken"]),
        (1, &json!("a-1"))
    );
    first
}

/// A new machine picks the fleet up while neither of the others is there, and they find it once they are back.
async fn a_third_picks_up(at: (Place, &str), [a, b]: [&Joined; 2], (key, first): (&Key, &Login)) {
    let c = picks_up(at).await;
    edits(&c, "history.jsonl", "of this machine");
    reads(&c, "CLAUDE.md", Some("Be brief.")).await;
    let third = asked_for(&c, key, &login_at(&c, key)).await;
    assert!(third.renewed > first.renewed, "{third:?}");
    c.fleet(|is| is["machines"] == 3 && is["leader"] == json!(c.id()))
        .await;

    // The first ones find at Google who it is, and talk to it.
    tokio::join!(a.relay.mend(), b.relay.mend());
    a.links().look_there_again();
    a.sees(&c.id(), is_up).await;
    b.sees(&c.id(), is_up).await;
}

/// No token was used twice, and nobody but the fleet can read what lies at Google.
fn is_sealed_and_once(world: &World) {
    assert!(!world.twice, "no token was ever sent twice");
    let files = world.files();
    let is_store = |(name, _): &&(String, Vec<u8>)| name == "store" || name == "cdeck-fleet";
    assert_eq!(files.iter().filter(is_store).count(), 1);
    let is_open = |(_, file): &(String, Vec<u8>)| {
        let text = String::from_utf8_lossy(file);
        ["a-1", "r-1", "Be brief"]
            .iter()
            .any(|one| text.contains(one))
    };
    assert!(!files.iter().any(is_open), "all of it is sealed");
}

/// Look on `at` which logins are due, until `key` was renewed `times`.
async fn renews(at: &Joined, key: &Key, times: u64) {
    let renewed = async {
        while login_at(at, key).renewed < times {
            at.links().renew_the_due(&at.router_arc()).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, renewed).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_used_up_day_stops_no_renewal_and_a_machine_that_was_shut_out_never_renews_alone() {
    let (world, base, [a, b]) = two().await;
    keeps(&a, (DECK, &base), false).await;
    let first = world.lock().unwrap().sign_ins;
    for at in [&a, &b] {
        at.fleet(|is| is["copy"]["kept_ms"].is_i64()).await;
    }
    let (leader, other) = if a.links().leads() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let (paid, late) = (Kind::Login.of("grok"), Kind::Login.of("later"));
    leader.write(paid.clone(), json!(due_at(&base)));
    other.has(&paid).await;

    world.lock().unwrap().serves = Serves::NoMore;
    for _ in 0..5 {
        other.links().renew_the_due(&other.router_arc()).await;
    }
    assert_eq!(login_at(other, &paid).renewed, 0, "only the leader may");
    renews(leader, &paid, 1).await;
    let is = leader.fleet(|is| is["copy"]["fault"].is_string()).await;
    let fault = is["copy"]["fault"].as_str().unwrap();
    assert!(fault.contains("takes no more"), "{fault}");
    assert_eq!(is["copy"]["has_ended"], false);
    world.lock().unwrap().serves = Serves::Well;
    leader.links().look_there_again();
    leader.fleet(|is| is["copy"]["fault"].is_null()).await;

    // One of them is out of reach while the fleet signs in anew and ends all sign-ins before.
    let login = |of: &str| {
        let mut login = due_at(&base);
        login.grant["refreshToken"] = json!(of);
        login.claim = Some(crate::fleet::cloud::fresh(crate::fleet::cloud::For::Claim).unwrap());
        login
    };
    leader.write(late.clone(), json!(login("r-late")));
    other.has(&late).await;
    tokio::join!(leader.relay.cut(), other.relay.cut());
    other.fleet(|is| is["leader"] == json!(other.id())).await;
    keeps(leader, (DECK, &base), true).await;
    assert!(!world.lock().unwrap().counts(first));
    for _ in 0..20 {
        other.links().renew_the_due(&other.router_arc()).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(login_at(other, &late).renewed, 0, "the others may be at it");
    let is = other.fleet(|is| is["copy"]["fault"].is_string()).await;
    assert!(
        is["copy"]["fault"]
            .as_str()
            .unwrap()
            .contains("does not count")
    );
    renews(leader, &late, 1).await;
    assert!(!world.lock().unwrap().twice);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sign_in_to_google_that_has_ended_keeps_no_login_from_being_renewed() {
    for place in [DRIVE, DECK] {
        renewed_without_google(place).await;
    }
}

async fn renewed_without_google(place: Place) {
    let (world, base, [a, b]) = two().await;
    keeps(&a, (place, &base), false).await;
    for at in [&a, &b] {
        at.fleet(|is| is["copy"]["kept_ms"].is_i64()).await;
    }

    world.lock().unwrap().serves = Serves::Nobody;
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(due_at(&base)));
    renews(&a, &key, 1).await;
    // The one that only has it told says the same.
    for at in [&a, &b] {
        let says = |is: &Value| is["copy"]["has_ended"] == true && is["copy"]["fault"].is_string();
        let is = at.fleet(says).await;
        let fault = is["copy"]["fault"].as_str().unwrap();
        assert!(fault.contains("has ended"), "{fault}");
    }
    world.lock().unwrap().serves = Serves::Well;
    a.links().look_there_again();
    let is_well = |is: &Value| is["copy"]["has_ended"] == false && is["copy"]["fault"].is_null();
    b.fleet(is_well).await;
}

/// Wait until all that is said on `at` lies at Google.
async fn brings_its_talk(at: &Joined) {
    let brought = async {
        while !at.links().has_brought_talk() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, brought).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_machine_finds_the_whole_chat_in_drive_when_all_others_are_off() {
    chat_is_picked_up(DRIVE).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_machine_finds_the_whole_chat_at_a_deck_when_all_others_are_off() {
    chat_is_picked_up(DECK).await;
}

async fn chat_is_picked_up(place: Place) {
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let a = machine(&base).await;
    keeps(&a, (place, &base), false).await;
    a.machine.open("t1", "native").await;
    let (pile, large) = shows_a_large_one(&a).await;
    let secret = a.sends(picture("a secret")).await.1["pile"].clone();
    let secret = secret.as_str().unwrap();
    shows(&a, "p2", secret).await;
    brings_its_talk(&a).await;

    let talk = is_taken_back(&world, &a, secret).await;
    a.relay.cut().await;
    let c = picks_up((place, &base)).await;
    // One file after the other.
    c.talk("t1", |theirs| theirs["posts"] == talk["posts"])
        .await;
    assert_eq!(c.opens(&format!("inbox/files/{pile}")).await, (200, large));
    let books = c.links().inbox().unwrap().paths();
    let names_it = |book: &PathBuf| std::fs::read_to_string(book).unwrap().contains(secret);
    assert!(!books.iter().any(names_it), "the picture is forgotten");
    let is_open = |(_, file): &(String, Vec<u8>)| {
        let text = String::from_utf8_lossy(file);
        text.contains("And now?") || text.contains("large")
    };
    assert!(!world.lock().unwrap().files().iter().any(is_open));
}

fn picture(of: &str) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n", of.as_bytes()].concat()
}

/// A picture that does not fit into one file at Google, and its name.
async fn shows_a_large_one(at: &Joined) -> (String, Vec<u8>) {
    let large = picture(&"large ".repeat(1 << 20));
    let kept = at.links().inbox().unwrap().piles();
    let pile = kept.keep(&large).unwrap().0;
    shows(at, "p1", &pile).await;
    (pile, large)
}

/// The person shows the picture `pile` in the post `id`, and has an answer.
async fn shows(at: &Joined, id: &str, pile: &str) {
    let content = json!([{ "kind": "image", "pile": pile, "alt": "a sign" }]);
    says(at, json!({ "id": id, "content": content })).await;
}

async fn says(at: &Joined, body: Value) {
    let id = body["id"].as_str().unwrap().to_owned();
    let (status, sent) = at.writes("t1", body).await;
    assert_eq!(status, 200, "{sent}");
    at.talk("t1", is_answered(&id)).await;
}

/// What is removed goes to Google as well, with the picture that nothing else shows. The chat as it is then.
async fn is_taken_back(world: &Mutex<World>, at: &Joined, secret: &str) -> Value {
    let before = world.lock().unwrap().files().len();
    let (status, removed) = at.writes("t1/p2/remove", json!({ "id": "r1" })).await;
    assert_eq!(status, 200, "{removed}");
    brings_its_talk(at).await;
    assert_eq!(at.opens(&format!("inbox/files/{secret}")).await.0, 404);
    says(at, json!({ "id": "p3", "text": "And now?" })).await;
    brings_its_talk(at).await;
    let after = world.lock().unwrap().files().len();
    assert!(after <= before, "small files become one");
    at.talk("t1", |talk| post(talk, "p3").is_object()).await
}

/// A fleet is kept in one place. One that goes on to a browser deck agrees there anew on who renews a login, and
/// one that signs out of Drive ends the sign-in at Google too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fleet_moves_from_drive_to_a_deck_and_is_never_kept_in_both() {
    let (world, base, [a, b]) = two().await;
    keeps(&a, (DRIVE, &base), false).await;
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(due_at(&base)));
    b.has(&key).await;
    a.fleet(|is| is["copy"]["at"] == DRIVE && is["copy"]["kept_ms"].is_i64())
        .await;
    renews_on_either(&[&a, &b], &key, 1).await;
    let claim = |at: &Joined| login_at(at, &key).claim.unwrap();
    assert!(!claim(&a).starts_with("claim-"));

    let moved = keeps(&a, (DECK, &base), false).await;
    assert_eq!(moved["left"], "Google Drive");
    for at in [&a, &b] {
        at.fleet(|is| is["copy"]["at"] == DECK && is["copy"]["kept_ms"].is_i64())
            .await;
        let held = at.store().held().unwrap();
        assert!(held.entries.get::<Value>(&Kind::Drive.alone()).is_none());
    }
    let start = json!({ "step": "start", "passphrase": WORDS });
    assert_eq!(a.order(DRIVE, start).await.0, 409, "the deck keeps it");
    let mut due = login_at(&a, &key);
    (due.from_ms, due.until_ms) = (now_ms() - 9_000_000, now_ms() + 1_000_000);
    a.write(key.clone(), json!(due));
    renews_on_either(&[&a, &b], &key, 2).await;
    assert!(claim(&a).starts_with("claim-"));

    a.order(DECK, json!({ "step": "out" })).await;
    a.fleet(|is| is["copy"].is_null()).await;
    keeps(&a, (DRIVE, &base), false).await;
    let (status, done) = a
        .order(DRIVE, json!({ "step": "out", "erase": true }))
        .await;
    assert_eq!((status, &done["was"]), (200, &json!("me@example.com")));
    let world = world.lock().unwrap();
    assert_eq!(world.revoked, ["g-3"]);
    let is_claim = |(name, _): &(String, Vec<u8>)| name == "cdeck-claim";
    assert!(world.drive.values().all(is_claim), "a claim alone stays");
    assert!(!world.twice);
}

/// Look on each of `all` which logins are due, until each has `key` renewed `times`.
async fn renews_on_either(all: &[&Joined], key: &Key, times: u64) {
    let renewed = async {
        while all.iter().any(|at| login_at(at, key).renewed < times) {
            for at in all {
                at.links().renew_the_due(&at.router_arc()).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let limit = Duration::from_secs(20);
    tokio::time::timeout(limit, renewed).await.expect("in time");
}
