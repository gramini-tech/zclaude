//! A browser at the browser deck, and two machines that reach each other through the relay alone.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::long::{holds_a_long_talk, holds_a_long_work};
use super::machines::{Joined, QUICK, bring_in, dial_itself, is_up};
use super::told::furnishes;
use crate::afar::cpace::Given;
use crate::afar::noise::{Pair, public_of};
use crate::afar::testkit::{Browser, begins, proves};
use crate::fleet::cloud::account::{Place, SignIn};
use crate::fleet::code::{Code, step_at};
use crate::fleet::entries::Kind;
use crate::model::paths::{hex, unhex};
use crate::model::testkit::{Answer, http_server, web_client};
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::{TOKEN, model};

const NOBODY: Value = Value::Null;
const BEGINS: u8 = 0;
const SAYS: u8 = 2;

type Ends = Arc<Mutex<HashMap<Vec<u8>, mpsc::UnboundedSender<Message>>>>;

/// What the relay does, in a few lines: it writes who a message is from over whom it is for.
pub(super) struct Post {
    ends: Ends,
    address: String,
    /// How often the machines asked that every browser signs in again.
    sign_outs: Arc<Mutex<u32>>,
}

impl Post {
    async fn opened() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let post = Self {
            ends: Ends::default(),
            address,
            sign_outs: Arc::default(),
        };
        let (ends, sign_outs) = (Arc::clone(&post.ends), Arc::clone(&post.sign_outs));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&ends), Arc::clone(&sign_outs)));
            }
        });
        post
    }

    fn tell(ends: &Ends, text: &Value) {
        let ends = ends.lock().unwrap();
        ends.values().for_each(|end| {
            let _ = end.send(Message::text(text.to_string()));
        });
    }

    /// The machine `other`, once it is there.
    async fn end(&self, other: &[u8; 32]) -> mpsc::UnboundedSender<Message> {
        let limit = Instant::now() + Duration::from_secs(15);
        loop {
            let there = self.ends.lock().unwrap().get(&other[..]).cloned();
            if let Some(there) = there {
                return there;
            }
            assert!(Instant::now() < limit, "the machine is not at the relay");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Hold a line to the machine `other` as the browser `own`.
    pub(super) async fn browser(&self, other: &[u8; 32], own: &Pair) -> Browser {
        let address: [u8; 32] = crate::model::cipher::random().unwrap();
        let (to_me, comes) = mpsc::unbounded_channel();
        self.ends.lock().unwrap().insert(address.to_vec(), to_me);
        let there = self.end(other).await;
        let line = held_by(own, (address, other), there, comes).await;
        line.expect("the machine hangs up")
    }
}

/// A line of the browser `own` with the machine `other`, over messages that begin with `address`. `None`:
/// the machine hangs up.
pub(super) async fn held_by(
    own: &Pair,
    (address, other): ([u8; 32], &[u8; 32]),
    there: mpsc::UnboundedSender<Message>,
    mut comes: mpsc::UnboundedReceiver<Message>,
) -> Option<Browser> {
    let packet = move |part: u8, bytes: &[u8]| {
        let all = [&address[..], &[0, 0, 0, 1, part], bytes].concat();
        there.send(Message::Binary(all.into())).is_ok()
    };
    let (hello, begun) = begins(other, own.clone(), b"cdeck line 1");
    packet(BEGINS, &hello);
    let (says, mut said) = mpsc::channel::<Bytes>(64);
    let (gives, hears) = mpsc::channel(4096);
    let line = begun(&answers(&mut comes).await?)?;
    tokio::spawn(async move {
        while let Some(bytes) = said.recv().await {
            packet(SAYS, &bytes);
        }
    });
    tokio::spawn(hears_what_is_said(comes, gives));
    Some(Browser::on(line, says, hears))
}

/// What the machine says to a hello. Who comes and goes at the relay is told meanwhile.
async fn answers(comes: &mut mpsc::UnboundedReceiver<Message>) -> Option<Bytes> {
    loop {
        if let Message::Binary(answer) = comes.recv().await? {
            return (answer[36] == SAYS).then(|| answer.slice(37..));
        }
    }
}

/// What the other end of a browser's line says on it, until it hangs up.
async fn hears_what_is_said(
    mut comes: mpsc::UnboundedReceiver<Message>,
    gives: mpsc::Sender<Bytes>,
) {
    while let Some(message) = comes.recv().await {
        match message {
            Message::Binary(bytes) if bytes[36] == SAYS => {
                let _ = gives.send(bytes.slice(37..)).await;
            }
            Message::Binary(_) => return,
            _ => {}
        }
    }
}

/// Who dials, once the socket is one. `None`: they hung up before.
async fn opened(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.ok()?);
    }
    let head = String::from_utf8(head).unwrap();
    assert!(
        head.to_lowercase().contains("authorization: bearer t"),
        "{head}"
    );
    let key = head.split("key=").nth(1).unwrap();
    let key = unhex(&key[..64]).unwrap();
    let up =
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: upgrade\r\n\r\n";
    stream.write_all(up.as_bytes()).await.ok()?;
    Some(key)
}

/// To whom a packet names, under the address of whom it came from.
fn passes_on(ends: &Ends, from: &[u8], packet: &[u8]) {
    let whom = ends.lock().unwrap().get(&packet[..32]).cloned();
    if let Some(whom) = whom {
        let _ = whom.send(Message::Binary([from, &packet[32..]].concat().into()));
    }
}

/// Who is there, with `key` among them from now on.
fn hello(ends: &Ends, key: &[u8], gives: &mpsc::UnboundedSender<Message>) -> Message {
    let mut ends = ends.lock().unwrap();
    ends.insert(key.to_vec(), gives.clone());
    let there = ends.keys().map(|key| json!({ "key": hex(key) }));
    Message::text(json!({ "there": there.collect::<Vec<_>>() }).to_string())
}

async fn serve(mut stream: TcpStream, ends: Ends, sign_outs: Arc<Mutex<u32>>) {
    let Some(key) = opened(&mut stream).await else {
        return;
    };
    let socket = WebSocketStream::from_raw_socket(stream, Role::Server, None).await;
    let (mut to, mut from) = socket.split();
    let (gives, mut comes) = mpsc::unbounded_channel();
    Post::tell(&ends, &json!({ "came": { "key": hex(&key) } }));
    let _ = to.send(hello(&ends, &key, &gives)).await;
    loop {
        tokio::select! {
            Some(message) = comes.recv() => {
                if to.send(message).await.is_err() {
                    break;
                }
            }
            message = from.next() => match message {
                Some(Ok(Message::Binary(bytes))) => passes_on(&ends, &key, &bytes),
                Some(Ok(Message::Text(text))) if text.as_str() == "sign-out" => {
                    *sign_outs.lock().unwrap() += 1;
                }
                Some(Ok(_)) => {}
                _ => break,
            },
        }
    }
    if has_left(&ends, &key, &gives) {
        Post::tell(&ends, &json!({ "gone": hex(&key) }));
    }
}

/// Whether `key` is gone with this socket: it may have dialled anew before this one was over.
fn has_left(ends: &Ends, key: &[u8], gives: &mpsc::UnboundedSender<Message>) -> bool {
    let mut ends = ends.lock().unwrap();
    let is_this = ends.get(key).is_some_and(|now| now.same_channel(gives));
    is_this && ends.remove(key).is_some()
}

/// Sign the fleet of `at` in at the deck `place`.
fn signs_in_at(at: &Joined, place: Place) {
    let sign_in = SignIn {
        place,
        uid: "u".into(),
        email: "me@example.com".into(),
        at: 1,
        refresh_token: "r".into(),
    };
    at.write(Kind::Cloud.alone(), json!(sign_in));
}

/// The relay `post` as the place of a deck, with a Google that gives tokens and nothing else.
fn place_at(post: &Post) -> Place {
    let (google, _) = http_server(|seen| match seen.path() {
        "/v1/token" => Answer::ok(&json!({ "id_token": "t", "expires_in": "3600" })),
        _ => Answer::status(503, "{}"),
    });
    serde_json::from_value(json!({
        "address": post.address, "project": "p", "apiKey": "k",
        "client": { "client_id": "c", "client_secret": "s" },
        "servers": { "store": google, "accounts": google, "tokens": google },
    }))
    .unwrap()
}

pub(super) fn key_of(at: &Joined) -> [u8; 32] {
    public_of(at.store().keys.line.raw().unwrap())
}

pub(super) fn own() -> Pair {
    Pair::of(crate::model::cipher::random().unwrap()).unwrap()
}

/// Try `digits` of `step` on the line of `page` with the machine that has the key `other`.
pub(super) async fn tries(page: &mut Browser, other: &[u8; 32], step: u64, digits: &str) -> Value {
    let about = [&other[..], &step.to_be_bytes()].concat();
    let name = page.line.name;
    let given = Given {
        digits: digits.as_bytes(),
        about: &about,
        line: &name,
    };
    let mine = given.share().unwrap();
    let asked = json!({ "step": step, "share": hex(&mine.public), "called": "Safari\n on iPhone" });
    let (status, said) = page.call("POST", "browsers/enter", &asked).await;
    assert_eq!(status, 200, "{said}");
    if said["is"] != "ok" {
        return said;
    }
    let theirs = unhex(said["share"].as_str().unwrap()).unwrap();
    let proof = proves(&given, &mine, &theirs.try_into().unwrap()).unwrap();
    let shown = json!({ "proof": hex(&proof.of_first) });
    let (_, said) = page.call("POST", "browsers/enter", &shown).await;
    if said["is"] == "in" {
        assert_eq!(
            said["proof"],
            hex(&proof.of_second),
            "the machine has them too"
        );
    }
    said
}

/// A machine whose fleet has an authenticator.
pub(super) async fn with_a_code(model: String) -> (Joined, Code) {
    let at = Joined::with(model, (true, QUICK), &[]).await;
    at.fleet(|is| is["leader"].is_string()).await;
    let (status, made) = at.order("code", json!({})).await;
    assert_eq!(status, 200, "{made}");
    assert!(
        made["link"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/cdeck:")
    );
    assert!(made["svg"].as_str().unwrap().contains("<svg") && made["text"].is_string());
    let key = made["key"].as_str().unwrap();
    let code = Code::of(key);
    let wrong = json!({ "key": key, "code": "000 00" });
    assert_eq!(at.order("code", wrong).await.0, 400);
    let digits = code.digits(step_at(now_ms())).unwrap();
    let (status, said) = at
        .order("code", json!({ "key": key, "code": digits }))
        .await;
    assert_eq!(status, 200, "{said}");
    (at, code)
}

/// The same, and it is at the relay.
pub(super) async fn deck() -> (Post, Joined, Code) {
    deck_with(model()).await
}

/// The same, where the model at `model` does the work.
pub(super) async fn deck_with(model: String) -> (Post, Joined, Code) {
    let (post, (at, code)) = tokio::join!(Post::opened(), with_a_code(model));
    signs_in_at(&at, place_at(&post));
    at.fleet(|is| is["relay"]["up"] == true).await;
    (post, at, code)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_is_let_in_by_its_digits_once_and_put_out_by_a_word() {
    let (post, at, code) = deck().await;
    let (other, own) = (key_of(&at), own());
    let mut page = post.browser(&other, &own).await;
    for (method, path) in [("GET", "machines"), ("GET", "browsers"), ("POST", "start")] {
        assert_eq!(page.call(method, path, &NOBODY).await.0, 401, "{path}");
    }
    let step = step_at(now_ms());
    assert_eq!(
        tries(&mut page, &other, step, "000000").await["is"],
        "wrong"
    );
    let digits = code.digits(step).unwrap();
    let knows = tries(&mut page, &other, step, &digits).await;
    assert_eq!(knows["is"], "in", "{knows}");
    assert_eq!(knows["knows"]["machines"][0]["key"], hex(&other));

    // It is in, on this line and on the next, and nobody else comes in with the same digits.
    let (status, all) = page.call("GET", "browsers", &NOBODY).await;
    assert_eq!(
        (status, &all["browsers"][0]["called"]),
        (200, &json!("Safari on iPhone"))
    );
    assert_eq!(all["browsers"][0]["me"], true);
    assert_eq!(page.call("GET", "machines", &NOBODY).await.0, 200);
    assert_eq!(page.call("POST", "fleet/remove", &json!({})).await.0, 403);
    assert_eq!(page.call("GET", "profiles", &NOBODY).await.0, 403);
    let mut again = post.browser(&other, &own).await;
    assert_eq!(
        again.call("GET", "browsers/me", &NOBODY).await.1["me"],
        hex(&own.public)
    );
    let mut second = post.browser(&other, &super::browser::own()).await;
    assert_eq!(
        tries(&mut second, &other, step, &digits).await["is"],
        "late"
    );

    let out = json!({ "browser": hex(&own.public) });
    let (status, said) = at
        .machine
        .call("POST", "browsers/remove", TOKEN, &out)
        .await;
    assert_eq!(
        (status, &said["removed"]),
        (200, &json!("Safari on iPhone"))
    );
    assert!(
        page.is_over().await && again.is_over().await,
        "its lines end"
    );
    assert_eq!(*post.sign_outs.lock().unwrap(), 1);
    let mut after = post.browser(&other, &own).await;
    assert_eq!(after.call("GET", "machines", &NOBODY).await.0, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn five_wrong_tries_shut_the_door_until_a_machine_opens_it() {
    let (post, at, code) = deck().await;
    let other = key_of(&at);
    let mut page = post.browser(&other, &own()).await;
    let step = step_at(now_ms()) + 1;
    for _ in 0..5 {
        assert_eq!(tries(&mut page, &other, step, "12345").await["is"], "wrong");
    }
    let digits = code.digits(step).unwrap();
    let shut = tries(&mut page, &other, step, &digits).await;
    assert!(
        shut["is"] == "closed" && shut["until_ms"].as_i64() > Some(now_ms()),
        "{shut}"
    );
    let (status, _) = at
        .machine
        .call("POST", "browsers/open", TOKEN, &json!({}))
        .await;
    assert_eq!(status, 200);
    assert_eq!(tries(&mut page, &other, step, &digits).await["is"], "in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn machines_that_cannot_dial_each_other_meet_at_the_relay() {
    let (post, a, b) = tokio::join!(Post::opened(), Joined::new(false), Joined::new(false));
    bring_in(&a, &b).await;
    // The second one has to hear of the sign-in some other way the first time, as from Google. It is the
    // same one: with another, one of the two would dial the relay anew once they have met.
    let place = place_at(&post);
    signs_in_at(&a, place.clone());
    signs_in_at(&b, place);
    a.sees(&b.id(), is_up).await;
    b.sees(&a.id(), is_up).await;
    b.machine.open("t1", "native").await;
    let there = format!("at/{}/sessions", b.id());
    let (status, all) = a.machine.call("GET", &there, TOKEN, &NOBODY).await;
    assert_eq!(
        (status, &all["teams"][0]["opened"]["id"]),
        (200, &json!("t1")),
        "{all}"
    );
}

/// Files of the kinds that a page shows each in a way of its own.
fn writes_files(work: &std::path::Path) {
    std::fs::create_dir(work.join("src")).unwrap();
    let all = [
        (
            "README.md",
            "# Tides\n\nReads the *heights*:\n\n- as a table\n- as a line\n\n| month | m |\n| --- | --- |\n| May | 2.1 |\n",
        ),
        (
            "src/read.rs",
            "/// The height at noon.\npub fn read(line: &str) -> Option<f64> {\n    line.split(',').nth(1)?.parse().ok()\n}\n",
        ),
    ];
    for (name, text) in all {
        std::fs::write(work.join(name), text).unwrap();
    }
}

/// A machine for the browsers of the page's own test, which starts this: at the deck of `CDECK_TEST_DECK`,
/// until the file `CDECK_TEST_SAYS`, in which it says the key for codes, is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "the page's own test starts it"]
async fn a_machine_stands_at_a_real_relay() {
    let (Ok(address), Ok(says)) = (
        std::env::var("CDECK_TEST_DECK"),
        std::env::var("CDECK_TEST_SAYS"),
    ) else {
        panic!("the page's own test starts this with a deck");
    };
    let (at, code) = with_a_code(super::told::model()).await;
    let asked = web_client().get(format!("{address}/cdeck.json"));
    let asked = asked.send().await.unwrap();
    let text = asked.text().await.unwrap();
    // The browsers have to come over TLS, with a certificate that only they are told to take.
    let place = Place {
        address,
        ..serde_json::from_str(&text).unwrap()
    };
    signs_in_at(&at, place);
    at.fleet(|is| is["relay"]["up"] == true).await;
    dial_itself(&at);
    writes_files(&at.machine.work());
    furnishes(&at).await;
    holds_a_long_talk(&at.links().inbox_or().unwrap());
    holds_a_long_work(&at);
    at.machine.open("t1", "native").await;
    std::fs::write(&says, code.key()).unwrap();
    while std::path::Path::new(&says).exists() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
