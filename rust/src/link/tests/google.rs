//! A fleet with a folder in Google Drive: its logins are renewed by one machine at a time, and it is
//! picked up from there when none of its machines is on.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::inbox::{is_answered, post};
use super::machines::{Joined, QUICK, bring_in, edits, is_up, reads};
use crate::fleet::entries::{Key, Kind, Login};
use crate::fleet::logins::newer;
use crate::model::pool;
use crate::model::testkit::{Answer, Seen, http_server};
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::model;

/// Google, and the company of an account, which ends a login whose token comes twice.
#[derive(Default)]
struct World {
    /// Name and what is in it, by the file's id.
    files: BTreeMap<String, (String, Vec<u8>)>,
    ids: u32,
    used: BTreeSet<String>,
    twice: bool,
    /// Nobody is signed in to Google any more.
    is_over: bool,
}

fn token(world: &mut World, seen: &Seen) -> Answer {
    if seen.form("grant_type").as_deref() == Some("authorization_code") {
        let scope = "openid email https://www.googleapis.com/auth/drive.appdata";
        return Answer::ok(&json!({ "access_token": "g", "expires_in": 3600,
            "refresh_token": "g-lasting", "scope": scope }));
    }
    let given = seen.form("refresh_token").unwrap();
    if given == "g-lasting" && world.is_over {
        let why = r#"{"error":"invalid_grant","error_description":"Bad Request"}"#;
        return Answer::status(400, why);
    }
    if given == "g-lasting" {
        return Answer::ok(&json!({ "access_token": "g", "expires_in": 3600 }));
    }
    if !world.used.insert(given) {
        world.twice = true;
        return Answer::status(400, r#"{"error":"invalid_grant"}"#);
    }
    let n = world.used.len();
    Answer::ok(
        &json!({ "access_token": format!("a-{n}"), "refresh_token": format!("r-{n}"),
        "expires_in": 21_600, "token_type": "Bearer" }),
    )
}

/// What Drive makes of an upload: what is said of the file, and the file.
fn uploaded(seen: &Seen) -> (Value, Vec<u8>) {
    let mark = seen.header("content-type").unwrap().split_once("boundary=");
    let end = format!("\r\n--{}", mark.unwrap().1);
    let after = |bytes: &[u8], part: &[u8]| {
        let mut windows = bytes.windows(part.len());
        let at = windows.position(|window| window == part).unwrap();
        (bytes[..at].to_vec(), bytes[at + part.len()..].to_vec())
    };
    let (_, rest) = after(&seen.bytes, b"\r\n\r\n");
    let (about, rest) = after(&rest, end.as_bytes());
    let (_, rest) = after(&rest, b"\r\n\r\n");
    let (file, _) = after(&rest, end.as_bytes());
    (serde_json::from_slice(&about).unwrap(), file)
}

/// A new file, unless there is one of its name.
fn made(world: &mut World, seen: &Seen) -> Answer {
    let (about, text) = uploaded(seen);
    let part = |of: &str| about[of].as_str().unwrap().to_owned();
    if world.files.contains_key(&part("id")) {
        return Answer::status(409, "{}");
    }
    world.files.insert(part("id"), (part("name"), text));
    Answer::ok(&json!({}))
}

fn listed(world: &World, seen: &Seen) -> Answer {
    let asked = seen.query("q").unwrap();
    let is = |(_, (name, _)): &(&String, &(String, Vec<u8>))| asked.contains(&**name);
    let found = world.files.iter().filter(is);
    let found: Vec<Value> = found.map(|(id, _)| json!({ "id": id })).collect();
    Answer::ok(&json!({ "files": found }))
}

fn drive(world: &mut World, seen: &Seen) -> Answer {
    let id = seen.path().rsplit('/').next().unwrap().to_owned();
    match (&*seen.method, &*id) {
        ("GET", "generateIds") => {
            world.ids += 1;
            Answer::ok(&json!({ "ids": [format!("file-{}", world.ids)] }))
        }
        ("POST", _) => made(world, seen),
        ("GET", "files") => listed(world, seen),
        ("PATCH", _) => {
            world.files.get_mut(&id).unwrap().1.clone_from(&seen.bytes);
            Answer::ok(&json!({}))
        }
        ("GET", _) if seen.query("alt").is_some() => {
            let file = world.files.get(&id);
            file.map_or_else(
                || Answer::status(404, "{}"),
                |file| Answer::bytes(200, file.1.clone()),
            )
        }
        ("DELETE", _) => {
            world.files.remove(&id);
            Answer::ok(&json!({}))
        }
        ("GET", _) if !world.files.contains_key(&id) => Answer::status(404, "{}"),
        ("GET", _) => Answer::ok(&json!({ "createdTime": "2020-01-01T00:00:00.000Z" })),
        other => unreachable!("{other:?}"),
    }
}

fn answers(world: &Mutex<World>, seen: &Seen) -> Answer {
    let world = &mut *world.lock().unwrap();
    let base = format!("http://{}", seen.header("host").unwrap());
    match seen.path() {
        "/program" => Answer::ok(&json!({
            "client_id": "c", "client_secret": "s", "auth_uri": format!("{base}/ask"),
            "token_uri": format!("{base}/token"),
        })),
        "/token" if seen.method == "HEAD" => Answer::status(405, ""),
        "/token" => token(world, seen),
        _ if world.is_over => Answer::status(401, "{}"),
        _ => drive(world, seen),
    }
}

/// One of the machines, which knows this Google and no other.
async fn machine(base: &str) -> Joined {
    let program = format!("{base}/program");
    let more = [
        ("CDECK_GOOGLE_API", base),
        ("CDECK_GOOGLE_CLIENT_URL", &program),
    ];
    let machine = Joined::with(model(), (true, QUICK), &more).await;
    machine.fleet(|is| is["leader"].is_string()).await;
    machine
}

/// Do what a person does in the browser, for the sign-in that `what` begins.
async fn sign_in(at: &Joined, what: &str, body: Value) -> Value {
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

/// A new machine that picks up the fleet in Drive, which `words` open and nothing else.
async fn picks_up(base: &str, words: &str) -> Joined {
    let new = machine(base).await;
    let there = sign_in(&new, "pick", json!({ "step": "start" })).await;
    let fleet = there["fleets"][0]["id"].clone();
    let take = |words: &str| json!({ "step": "take", "fleet": fleet, "passphrase": words });
    assert_eq!(new.order("pick", take("another passphrase")).await.0, 400);
    let (status, taken) = new.order("pick", take(words)).await;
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
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let (a, b) = tokio::join!(machine(&base), machine(&base));
    bring_in(&a, &b).await;
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;

    let words = "correct horse battery";
    let short = json!({ "step": "start", "passphrase": "short" });
    assert_eq!(a.order("drive", short).await.0, 400);
    sign_in(&a, "drive", json!({ "step": "start", "passphrase": words })).await;

    let held = due_at(&base);
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(held));
    b.has(&key).await;
    edits(&b, "history.jsonl", "of this machine");
    edits(&a, "CLAUDE.md", "Be brief.");
    reads(&b, "CLAUDE.md", Some("Be brief.")).await;
    let kept = |world: &World| {
        world
            .files
            .values()
            .any(|(name, _)| name.starts_with("cdeck-files"))
    };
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
    a.fleet(|is| is["drive"]["kept_ms"].is_i64()).await;
    tokio::join!(a.relay.cut(), b.relay.cut());
    let second = asked_for(&b, &key, &first).await;
    assert_eq!(second.renewed, 2);
    // The other one does not try the token that is used up: it finds the new login in Drive.
    assert_eq!(asked_for(&a, &key, &first).await.grant, second.grant);
    b.fleet(|is| is["drive"]["fault"].is_null()).await;

    // A new machine, and neither of them is there.
    let c = picks_up(&base, words).await;
    edits(&c, "history.jsonl", "of this machine");
    reads(&c, "CLAUDE.md", Some("Be brief.")).await;
    let third = asked_for(&c, &key, &login_at(&c, &key)).await;
    assert!(third.renewed > first.renewed, "{third:?}");
    c.fleet(|is| is["machines"] == 3 && is["leader"] == json!(c.id()))
        .await;

    // The first ones find in Drive who it is, and talk to it.
    tokio::join!(a.relay.mend(), b.relay.mend());
    a.links().look_there_again();
    a.sees(&c.id(), is_up).await;
    b.sees(&c.id(), is_up).await;

    let world = world.lock().unwrap();
    assert!(!world.twice, "no token was ever sent twice");
    let stores = world
        .files
        .values()
        .filter(|(name, _)| name == "cdeck-fleet");
    assert_eq!(stores.count(), 1);
    let is_open = |(_, file): &(String, Vec<u8>)| {
        let text = String::from_utf8_lossy(file);
        ["a-1", "r-1", "Be brief"]
            .iter()
            .any(|one| text.contains(one))
    };
    assert!(!world.files.values().any(is_open), "all of it is sealed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sign_in_to_google_that_has_ended_keeps_no_login_from_being_renewed() {
    let world = Arc::new(Mutex::new(World::default()));
    let of = Arc::clone(&world);
    let (base, _) = http_server(move |seen| answers(&of, seen));
    let (a, b) = tokio::join!(machine(&base), machine(&base));
    bring_in(&a, &b).await;
    let start = json!({ "step": "start", "passphrase": "correct horse battery" });
    sign_in(&a, "drive", start).await;
    for at in [&a, &b] {
        at.fleet(|is| is["drive"]["kept_ms"].is_i64()).await;
    }

    world.lock().unwrap().is_over = true;
    let key = Kind::Login.of("grok");
    a.write(key.clone(), json!(due_at(&base)));
    let renewed = async {
        while login_at(&a, &key).renewed == 0 {
            a.links().renew_the_due(&a.router_arc()).await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    let limit = std::time::Duration::from_secs(20);
    tokio::time::timeout(limit, renewed).await.unwrap();
    // The one that only has it told says the same.
    for at in [&a, &b] {
        let is = at.fleet(|is| is["drive"]["has_ended"] == true).await;
        let fault = is["drive"]["fault"].as_str().unwrap();
        assert!(fault.contains("has ended"), "{fault}");
    }
    world.lock().unwrap().is_over = false;
    a.links().look_there_again();
    let is_well = |is: &Value| is["drive"]["has_ended"] == false && is["drive"]["fault"].is_null();
    b.fleet(is_well).await;
}

/// Wait until all that is said on `at` lies in Drive.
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
    let a = machine(&base).await;
    let words = "correct horse battery";
    sign_in(&a, "drive", json!({ "step": "start", "passphrase": words })).await;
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
    let before = world.lock().unwrap().files.len();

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
        world.lock().unwrap().files.len() <= before,
        "small files become one"
    );
    let talk = a.talk("t1", |talk| post(talk, "p3").is_object()).await;
    a.relay.cut().await;

    let c = picks_up(&base, words).await;
    // One file after the other.
    c.talk("t1", |theirs| theirs["posts"] == talk["posts"])
        .await;
    assert_eq!(c.opens(&format!("inbox/files/{pile}")).await, (200, large));
    let chat = c.links().inbox().unwrap();
    for book in chat.paths() {
        let book = std::fs::read_to_string(book).unwrap();
        assert!(!book.contains(&secret), "{book}");
    }
    let is_open = |(_, file): &(String, Vec<u8>)| {
        let text = String::from_utf8_lossy(file);
        text.contains("And now?") || text.contains("large")
    };
    assert!(!world.lock().unwrap().files.values().any(is_open));
}
