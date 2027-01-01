//! A fleet with its store in Firestore: its logins are renewed by one machine at a time, and it is
//! picked up from there when none of its machines is on.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::inbox::{is_answered, post};
use super::machines::{Joined, QUICK, bring_in, edits, is_up, reads};
use crate::accounts::oauth::pkce::base64url;
use crate::fleet::entries::{Key, Kind, Login};
use crate::fleet::logins::newer;
use crate::model::pool;
use crate::model::testkit::{Answer, Seen, http_server};
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::model;

/// Whether Firestore serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Serves {
    #[default]
    Well,
    /// Nobody is signed in any more.
    Nobody,
    /// The free amount of the day is used up.
    NoMore,
}

/// Google, and the company of an account, which ends a login whose token comes twice.
#[derive(Default)]
struct World {
    /// The documents by their path, each as it was written.
    documents: BTreeMap<String, Value>,
    sign_ins: u64,
    used: BTreeSet<String>,
    twice: bool,
    serves: Serves,
}

const ROOT: &str = "projects/p/databases/(default)/documents";

impl World {
    /// The name and the bytes of every file.
    fn files(&self) -> Vec<(&str, Vec<u8>)> {
        let all = self.documents.iter();
        let heads = all.filter(|(path, _)| path.contains("/files/") && !path.contains("/parts/"));
        let bytes = |of: &Value| {
            let bytes = of["bytes"]["bytesValue"].as_str().unwrap_or_default();
            STANDARD.decode(bytes).unwrap()
        };
        heads
            .map(|(path, head)| {
                let parts = self.documents.iter();
                let parts = parts.filter(|(of, _)| of.starts_with(&format!("{path}/parts/")));
                let parts = parts.flat_map(|(_, part)| bytes(part));
                let name = head["name"]["stringValue"].as_str().unwrap();
                (name, bytes(head).into_iter().chain(parts).collect())
            })
            .collect()
    }

    /// Whether the sign-in that is the `n`th still counts.
    fn counts(&self, n: u64) -> bool {
        let since = self.documents.get(&format!("{ROOT}/people/u"));
        let since = since.map_or("0", |is| is["since"]["integerValue"].as_str().unwrap());
        n >= since.parse().unwrap()
    }
}

fn refusal(status: u16, what: &str, why: &str) -> Answer {
    let said = json!({ "error": { "status": what, "message": why } });
    Answer::status(status, &said.to_string())
}

fn document(path: &str, fields: &Value) -> Value {
    json!({ "name": path, "fields": fields, "createTime": "2020-01-01T00:00:00.123456Z" })
}

/// A new token of the company for an old one.
fn token(world: &mut World, seen: &Seen) -> Answer {
    if seen.form("grant_type").as_deref() == Some("authorization_code") {
        return Answer::ok(&json!({ "access_token": "g", "expires_in": 3600, "id_token": "me" }));
    }
    if !world.used.insert(seen.form("refresh_token").unwrap()) {
        world.twice = true;
        return Answer::status(400, r#"{"error":"invalid_grant"}"#);
    }
    let n = world.used.len();
    Answer::ok(
        &json!({ "access_token": format!("a-{n}"), "refresh_token": format!("r-{n}"),
        "expires_in": 21_600, "token_type": "Bearer" }),
    )
}

fn signs_in(world: &mut World) -> Answer {
    world.sign_ins += 1;
    let n = world.sign_ins;
    let says = base64url(json!({ "auth_time": n }).to_string().as_bytes());
    Answer::ok(&json!({ "localId": "u", "email": "me@example.com",
        "idToken": format!("x.{says}.x"), "refreshToken": format!("lasting-{n}") }))
}

fn commit(world: &mut World, seen: &Seen) -> Answer {
    let asked: Value = serde_json::from_slice(&seen.bytes).unwrap();
    let writes = asked["writes"].as_array().unwrap();
    for write in writes {
        let is_there = write["update"]["name"]
            .as_str()
            .map(|path| world.documents.contains_key(path));
        match (write["currentDocument"]["exists"].as_bool(), is_there) {
            (Some(false), Some(true)) => return refusal(409, "ALREADY_EXISTS", "it is there"),
            (Some(true), Some(false)) => return refusal(404, "NOT_FOUND", "it is not there"),
            _ => {}
        }
    }
    for write in writes {
        if let Some(path) = write["delete"].as_str() {
            assert!(!path.contains("/files/claim-"), "the rules refuse that");
            world.documents.remove(path);
            continue;
        }
        let path = write["update"]["name"].as_str().unwrap().to_owned();
        let mut fields = write["update"]["fields"].clone();
        if write["updateMask"].is_object() {
            fields["name"] = world.documents[&path]["name"].clone();
        }
        world.documents.insert(path, fields);
    }
    Answer::ok(&json!({}))
}

/// The documents that lie right under `folder`.
fn under(world: &World, folder: &str, is_wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
    let start = format!("{folder}/");
    let is_in = |path: &str| {
        path.strip_prefix(&start)
            .is_some_and(|rest| !rest.contains('/'))
    };
    let all = world.documents.iter();
    let all = all.filter(|(path, fields)| is_in(path) && is_wanted(fields));
    all.map(|(path, fields)| document(path, fields)).collect()
}

fn firestore(world: &mut World, seen: &Seen) -> Answer {
    let by = seen
        .header("authorization")
        .unwrap()
        .strip_prefix("Bearer t-");
    if !world.counts(by.unwrap().parse().unwrap()) {
        return refusal(
            403,
            "PERMISSION_DENIED",
            "Missing or insufficient permissions.",
        );
    }
    if world.serves == Serves::NoMore {
        return refusal(429, "RESOURCE_EXHAUSTED", "Quota exceeded.");
    }
    let path = seen.path().strip_prefix("/v1/").unwrap();
    if path.ends_with(":commit") {
        return commit(world, seen);
    }
    if let Some(folder) = path.strip_suffix(":runQuery") {
        let asked: Value = serde_json::from_slice(&seen.bytes).unwrap();
        let name = &asked["structuredQuery"]["where"]["fieldFilter"]["value"];
        let found = under(world, &format!("{folder}/files"), |fields| {
            fields["name"] == *name
        });
        let rows = found.into_iter().map(|one| json!({ "document": one }));
        return Answer::ok(&json!(rows.collect::<Vec<_>>()));
    }
    if path.ends_with("/fleets") {
        return Answer::ok(&json!({ "documents": under(world, path, |_| true) }));
    }
    let found = world.documents.get(path);
    found.map_or_else(
        || refusal(404, "NOT_FOUND", "it is not there"),
        |fields| Answer::ok(&document(path, fields)),
    )
}

fn answers(world: &Mutex<World>, seen: &Seen) -> Answer {
    let world = &mut *world.lock().unwrap();
    let base = format!("http://{}", seen.header("host").unwrap());
    match seen.path() {
        "/cdeck.json" => Answer::ok(&json!({
            "project": "p", "apiKey": "k",
            "client": { "client_id": "c", "client_secret": "s", "auth_uri": format!("{base}/ask"),
                "token_uri": format!("{base}/token") },
            "servers": { "store": base, "accounts": base, "tokens": base },
        })),
        "/token" if seen.method == "HEAD" => Answer::status(405, ""),
        "/token" => token(world, seen),
        "/v1/accounts:signInWithIdp" => signs_in(world),
        "/v1/token" if world.serves == Serves::Nobody => refusal(400, "", "TOKEN_EXPIRED"),
        "/v1/token" => {
            let lasting = seen.form("refresh_token").unwrap();
            let n = lasting.strip_prefix("lasting-").unwrap();
            Answer::ok(&json!({ "id_token": format!("t-{n}"), "expires_in": "3600" }))
        }
        _ if world.serves == Serves::Nobody => Answer::status(401, "{}"),
        _ => firestore(world, seen),
    }
}

async fn machine() -> Joined {
    let machine = Joined::with(model(), (true, QUICK), &[]).await;
    machine.fleet(|is| is["leader"].is_string()).await;
    machine
}

/// Sign the fleet of `at` in at the browser deck at `base`.
async fn keeps(at: &Joined, base: &str, is_anew: bool) {
    let start = json!({ "step": "start", "address": base, "passphrase": WORDS, "anew": is_anew });
    sign_in(at, "cloud", start).await;
}

const WORDS: &str = "correct horse battery";

/// Google, and two machines of one fleet that know of each other.
async fn two() -> (Arc<Mutex<World>>, String, [Joined; 2]) {
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let (a, b) = tokio::join!(machine(), machine());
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

/// A new machine that picks up the fleet in Firestore, which its passphrase opens and nothing else.
async fn picks_up(base: &str) -> Joined {
    let new = machine().await;
    let start = json!({ "step": "start", "address": base });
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

/// A later login than `held` for somebody on `at` whose token was refused.
async fn asked_for(at: &Joined, key: &Key, held: &Login) -> Login {
    let (home, key, held) = (at.home.clone(), key.clone(), held.clone());
    let later = pool::blocking(move || newer(&home, &key, &held)).await;
    later.expect("a later login")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_machine_at_a_time_renews_a_login_and_a_new_one_picks_the_fleet_up_from_google() {
    let (world, base, [a, b]) = two().await;
    let short = json!({ "step": "start", "address": base, "passphrase": "short" });
    assert_eq!(a.order("cloud", short).await.0, 400);
    let nowhere = json!({ "step": "start", "passphrase": WORDS });
    assert_eq!(a.order("cloud", nowhere).await.0, 400);
    keeps(&a, &base, false).await;

    let held = due_at(&base);
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(held));
    b.has(&key).await;
    edits(&b, "history.jsonl", "of this machine");
    edits(&a, "CLAUDE.md", "Be brief.");
    reads(&b, "CLAUDE.md", Some("Be brief.")).await;
    let kept = |world: &World| world.files().iter().any(|(name, _)| *name == "files");
    while !kept(&world.lock().unwrap()) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // Both see that it is due, again and again, until one of them has renewed it for both.
    while login_at(&a, &key).renewed == 0 || login_at(&b, &key).renewed == 0 {
        let due = |at: &Joined| {
            let (links, router) = (at.links(), at.router_arc());
            async move { links.renew_the_due(&router).await }
        };
        tokio::join!(due(&a), due(&b));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let first = login_at(&b, &key);
    assert_eq!(first, login_at(&a, &key));
    assert_eq!(
        (first.renewed, &first.grant["accessToken"]),
        (1, &json!("a-1"))
    );

    // Cut off from the other one, and its token refused: it renews by itself.
    a.fleet(|is| is["cloud"]["kept_ms"].is_i64()).await;
    tokio::join!(a.relay.cut(), b.relay.cut());
    let second = asked_for(&b, &key, &first).await;
    assert_eq!(second.renewed, 2);
    // The other one does not try the token that is used up: it finds the new login there.
    assert_eq!(asked_for(&a, &key, &first).await.grant, second.grant);
    b.fleet(|is| is["cloud"]["fault"].is_null()).await;

    // A new machine, and neither of them is there.
    let c = picks_up(&base).await;
    edits(&c, "history.jsonl", "of this machine");
    reads(&c, "CLAUDE.md", Some("Be brief.")).await;
    let third = asked_for(&c, &key, &login_at(&c, &key)).await;
    assert!(third.renewed > first.renewed, "{third:?}");
    c.fleet(|is| is["machines"] == 3 && is["leader"] == json!(c.id()))
        .await;

    // The first ones find in Firestore who it is, and talk to it.
    tokio::join!(a.relay.mend(), b.relay.mend());
    a.links().look_there_again();
    a.sees(&c.id(), is_up).await;
    b.sees(&c.id(), is_up).await;

    let world = world.lock().unwrap();
    assert!(!world.twice, "no token was ever sent twice");
    let files = world.files();
    assert_eq!(files.iter().filter(|(name, _)| *name == "store").count(), 1);
    let is_open = |(_, file): &(&str, Vec<u8>)| {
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
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    let limit = std::time::Duration::from_secs(20);
    tokio::time::timeout(limit, renewed).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_used_up_day_stops_no_renewal_and_a_machine_that_was_shut_out_never_renews_alone() {
    let (world, base, [a, b]) = two().await;
    keeps(&a, &base, false).await;
    let first = world.lock().unwrap().sign_ins;
    for at in [&a, &b] {
        at.fleet(|is| is["cloud"]["kept_ms"].is_i64()).await;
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
    let is = leader.fleet(|is| is["cloud"]["fault"].is_string()).await;
    let fault = is["cloud"]["fault"].as_str().unwrap();
    assert!(fault.contains("takes no more"), "{fault}");
    assert_eq!(is["cloud"]["has_ended"], false);
    world.lock().unwrap().serves = Serves::Well;
    leader.links().look_there_again();
    leader.fleet(|is| is["cloud"]["fault"].is_null()).await;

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
    keeps(leader, &base, true).await;
    assert!(!world.lock().unwrap().counts(first));
    for _ in 0..20 {
        other.links().renew_the_due(&other.router_arc()).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(login_at(other, &late).renewed, 0, "the others may be at it");
    let is = other.fleet(|is| is["cloud"]["fault"].is_string()).await;
    assert!(
        is["cloud"]["fault"]
            .as_str()
            .unwrap()
            .contains("does not count")
    );
    renews(leader, &late, 1).await;
    assert!(!world.lock().unwrap().twice);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sign_in_to_google_that_has_ended_keeps_no_login_from_being_renewed() {
    let (world, base, [a, b]) = two().await;
    keeps(&a, &base, false).await;
    for at in [&a, &b] {
        at.fleet(|is| is["cloud"]["kept_ms"].is_i64()).await;
    }

    world.lock().unwrap().serves = Serves::Nobody;
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(due_at(&base)));
    renews(&a, &key, 1).await;
    // The one that only has it told says the same.
    for at in [&a, &b] {
        let is = at.fleet(|is| is["cloud"]["has_ended"] == true).await;
        let fault = is["cloud"]["fault"].as_str().unwrap();
        assert!(fault.contains("has ended"), "{fault}");
    }
    world.lock().unwrap().serves = Serves::Well;
    a.links().look_there_again();
    let is_well = |is: &Value| is["cloud"]["has_ended"] == false && is["cloud"]["fault"].is_null();
    b.fleet(is_well).await;
}

/// Wait until all that is said on `at` lies in Firestore.
async fn brings_its_talk(at: &Joined) {
    let brought = async {
        while !at.links().has_brought_talk() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let limit = std::time::Duration::from_secs(20);
    tokio::time::timeout(limit, brought).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_machine_finds_the_whole_chat_in_google_when_all_others_are_off() {
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let a = machine().await;
    keeps(&a, &base, false).await;
    a.machine.open("t1", "native").await;
    let picture = |of: &str| [b"\x89PNG\r\n\x1a\n", of.as_bytes()].concat();
    let shows = async |id: &str, picture: Vec<u8>| {
        let pile = a.sends(picture).await.1["pile"].clone();
        let content = json!([{ "kind": "text", "text": id },
            { "kind": "image", "pile": pile, "alt": "a sign" }]);
        let sent = a
            .writes("t1", json!({ "id": id, "content": content }))
            .await;
        assert_eq!(sent.0, 200, "{}", sent.1);
        a.talk("t1", |talk| post(talk, id)["about"]["answer"].is_string())
            .await;
        pile.as_str().unwrap().to_owned()
    };
    // More than fits into one file there.
    let large = picture(&"large ".repeat(1 << 20));
    let kept = a.links().inbox().unwrap().piles();
    let pile = kept.keep(&large).unwrap().0;
    let content = json!([{ "kind": "image", "pile": pile, "alt": "a sign" }]);
    a.writes("t1", json!({ "id": "p1", "content": content }))
        .await;
    a.talk("t1", is_answered("p1")).await;
    let secret = shows("p2", picture("a secret")).await;
    brings_its_talk(&a).await;
    let before = world.lock().unwrap().files().len();

    // What is removed goes there as well, with the picture that nothing else shows.
    let removed = a.writes("t1/p2/remove", json!({ "id": "r1" })).await;
    assert_eq!(removed.0, 200, "{}", removed.1);
    brings_its_talk(&a).await;
    assert_eq!(a.opens(&format!("inbox/files/{secret}")).await.0, 404);
    a.writes("t1", json!({ "id": "p3", "text": "And now?" }))
        .await;
    a.talk("t1", is_answered("p3")).await;
    brings_its_talk(&a).await;
    assert!(
        world.lock().unwrap().files().len() <= before,
        "small files become one"
    );
    let talk = a.talk("t1", |talk| post(talk, "p3").is_object()).await;
    a.relay.cut().await;

    let c = picks_up(&base).await;
    // One file after the other.
    c.talk("t1", |theirs| theirs["posts"] == talk["posts"])
        .await;
    assert_eq!(c.opens(&format!("inbox/files/{pile}")).await, (200, large));
    let chat = c.links().inbox().unwrap();
    for book in chat.paths() {
        let book = std::fs::read_to_string(book).unwrap();
        assert!(!book.contains(&secret), "{book}");
    }
    let is_open = |(_, file): &(&str, Vec<u8>)| {
        let text = String::from_utf8_lossy(file);
        text.contains("And now?") || text.contains("large")
    };
    assert!(!world.lock().unwrap().files().iter().any(is_open));
}
