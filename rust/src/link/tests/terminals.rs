//! A browser at a terminal of a machine that it is not connected to, and everybody else, who gets none.

use std::net::SocketAddr;
use std::path::PathBuf;

use bytes::{Buf as _, Bytes};
use prost::Message as _;
use serde_json::{Value, json};

use super::browser::{deck, deck_with, key_of, own, tries, with_a_code};
use super::machines::{Joined, bring_in, is_up};
use crate::afar::frames::{Ask, Frame, What};
use crate::afar::testkit::Browser;
use crate::fleet::code::step_at;
use crate::model::testkit::{Answer, Requests, http_server};
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::{TOKEN, is, model, reply};
use crate::terminal::ticket;
use crate::wire::made::{Drawn, Keys, Size, Typed, View, typed};

const NOBODY: Value = Value::Null;

/// Two machines of a fleet that has an authenticator, for a window at the first one.
pub(crate) struct Two {
    /// The daemon of the first one.
    pub(crate) address: SocketAddr,
    /// The second one, by its id.
    pub(crate) there: String,
    /// A folder on it with one file, `a.txt`.
    pub(crate) work: PathBuf,
    pub(crate) digits: String,
    _machines: (Joined, Joined),
}

pub(crate) async fn two_with_digits() -> Two {
    let (a, code) = with_a_code(model()).await;
    let b = Joined::new(true).await;
    bring_in(&a, &b).await;
    a.sees(&b.id(), is_up).await;
    Two {
        address: a.machine.url.trim_start_matches("http://").parse().unwrap(),
        there: b.id(),
        work: b.machine.work(),
        digits: code.digits(step_at(now_ms())).unwrap(),
        _machines: (a, b),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn digits_are_good_for_one_pass_and_the_pass_for_terminals_alone() {
    let (at, code) = with_a_code(model()).await;
    let enter = async |digits: &str| {
        let given = json!({ "digits": digits });
        at.machine
            .call("POST", "terminals/enter", TOKEN, &given)
            .await
    };
    let list = async |pass: &str, path: &str, token: &str| {
        let asked = at.machine.request("GET", path, token);
        let asked = asked.header("x-cdeck-pass", pass).send().await;
        asked.unwrap().status().as_u16()
    };
    assert_eq!(enter("000000").await.0, 403);
    let digits = code.digits(step_at(now_ms())).unwrap();
    let (status, given) = enter(&digits).await;
    assert_eq!(status, 200, "{given}");
    let pass = given["pass"].as_str().unwrap();
    assert_eq!(enter(&digits).await.0, 409, "they were used");
    assert_eq!(list(pass, "terminals", TOKEN).await, 200);
    assert_eq!(list("", "terminals", TOKEN).await, 403);
    assert_eq!(
        list(&pass.replace(['0', '1'], "2"), "terminals", TOKEN).await,
        403
    );
    // It says that a person is there, and is no key to the API.
    assert_eq!(list(pass, "terminals", "").await, 401);
    for _ in 0..8 {
        enter("000000").await;
    }
    let (status, said) = enter("000000").await;
    assert_eq!(status, 403, "{said}");
    assert!(said.to_string().contains("None are taken for"), "{said}");
}

fn framed(is: typed::Is) -> What {
    let text = Typed { is: Some(is) }.encode_to_vec();
    let size = u32::try_from(text.len()).unwrap().to_be_bytes();
    What::Body([&[0][..], &size, &text].concat().into())
}

/// Look at the terminal at `path`; the call on which that is.
async fn looks(page: &mut Browser, path: &str) -> u32 {
    let stream = page.next();
    let heads = [("content-type", "application/grpc"), ("te", "trailers")];
    let asked = What::Ask(Ask {
        method: "POST".to_owned(),
        path: format!("/__cdeck/api/{path}/line"),
        heads: heads.map(|(a, b)| (a.to_owned(), b.to_owned())).into(),
        body: true,
    });
    page.say(stream, asked).await;
    let view = View {
        viewer: "page".to_owned(),
        after: 0,
        size: Some(Size { cols: 90, rows: 20 }),
    };
    page.say(stream, framed(typed::Is::View(view))).await;
    stream
}

/// Take the next message out of what has come, once it is whole.
fn next(held: &mut Vec<u8>) -> Option<Drawn> {
    let size = held.get(1..5)?.get_u32() as usize;
    let text = held.get(5..5 + size).map(Bytes::copy_from_slice)?;
    held.drain(..5 + size);
    Some(Drawn::decode(text).unwrap())
}

/// Hear the call `stream` until it has drawn `wanted`.
async fn until(page: &mut Browser, stream: u32, wanted: &str) {
    let (mut held, mut drawn) = (Vec::new(), String::new());
    while !drawn.contains(wanted) {
        let Frame { stream: of, what } = page.hear().await;
        if let What::Body(piece) = what
            && of == stream
        {
            let more = What::More(u32::try_from(piece.len()).unwrap());
            page.say(of, more).await;
            held.extend_from_slice(&piece);
        }
        while let Some(next) = next(&mut held) {
            drawn.push_str(&String::from_utf8_lossy(&next.drawn));
        }
    }
}

async fn types(page: &mut Browser, stream: u32, at: u64, keys: &str) {
    let typed = Bytes::copy_from_slice(keys.as_bytes());
    page.say(stream, framed(typed::Is::Keys(Keys { at, typed })))
        .await;
}

/// Everybody who is no person with a code: none of them opens, sees, unlocks or ends a terminal.
async fn refuses_all_others(at: &Joined, there: &str, id: &str) {
    let worker = at.machine.sessions.ticket(&"t1".into());
    let given = ["", TOKEN, &worker, "cdw_t1.0000", &ticket(TOKEN, id)];
    let calls = [
        ("GET", "terminals".to_owned()),
        ("POST", "terminals".to_owned()),
        ("POST", format!("terminals/{id}/unlock")),
        ("POST", format!("terminals/{id}/line")),
        ("DELETE", format!("terminals/{id}")),
    ];
    for token in given {
        for (method, path) in &calls {
            for path in [path.clone(), format!("at/{there}/{path}")] {
                let request = at.machine.request(method, &path, token);
                // Only the line between two machines carries a name that counts.
                let request = request.header("x-cdeck-by", "a browser");
                let status = request.json(&json!({ "cols": 9, "rows": 9 })).send().await;
                let status = status.unwrap().status().as_u16();
                assert!([401, 403].contains(&status), "{method} {path}: {status}");
            }
        }
    }
    // The ticket of this terminal opens the line of its holder and of no other, and nobody else's does.
    let other = ticket(TOKEN, "other").replace("other", id);
    for token in ["", TOKEN, &worker, &other] {
        let path = format!("{}/cdeck.Holder/Hold", at.machine.url);
        let asked = crate::model::testkit::web_client().post(path);
        let asked = asked.bearer_auth(token).send().await.unwrap();
        assert_eq!(asked.status().as_u16(), 401);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_types_into_a_terminal_of_another_machine_and_nobody_else_has_one() {
    let (post, a, code) = deck().await;
    let b = Joined::new(true).await;
    bring_in(&a, &b).await;
    a.sees(&b.id(), is_up).await;
    let (other, own) = (key_of(&a), own());
    let mut page = post.browser(&other, &own).await;
    assert_eq!(page.call("GET", "terminals", &NOBODY).await.0, 401);
    let step = step_at(now_ms());
    let digits = code.digits(step).unwrap();
    assert_eq!(tries(&mut page, &other, step, &digits).await["is"], "in");

    let there = b.id();
    let all = format!("at/{there}/terminals");
    let wanted = |id: &str| json!({ "id": id, "folder": b.machine.work(), "cols": 90, "rows": 20 });
    assert_eq!(page.call("POST", &all, &wanted("../x")).await.0, 400);
    // Who names it looks at it before it is there, and has one however often it is asked for.
    let id = "00112233445566ff".to_owned();
    let one = format!("{all}/{id}");
    let looks = looks(&mut page, &one).await;
    for _ in 0..2 {
        let (status, opened) = page.call("POST", &all, &wanted(&id)).await;
        assert_eq!((status, &opened["id"]), (200, &json!(id)), "{opened}");
        assert_eq!(opened["by"], "Safari on iPhone", "{opened}");
    }
    types(&mut page, looks, 0, "echo $((40 + 2)) in $(ls)\n").await;
    until(&mut page, looks, "42 in a.txt").await;
    let (_, list) = page.call("GET", &all, &NOBODY).await;
    assert_eq!(list["terminals"][0]["viewers"], 1, "{list}");

    refuses_all_others(&a, &there, &id).await;
    refuses_all_others(&b, &a.id(), &id).await;
    let (_, list) = page.call("GET", &all, &NOBODY).await;
    assert_eq!(list["terminals"].as_array().unwrap().len(), 1, "{list}");

    let unlock = format!("{one}/unlock");
    let tried = json!({ "password": "wrong" });
    let (_, is) = page.call("POST", &unlock, &tried).await;
    assert_eq!(is["refused"], "1 incorrect password attempt", "{is}");
    assert_eq!(
        page.call("POST", &unlock, &json!({})).await.1["open"],
        false
    );
    let tried = json!({ "password": "right" });
    assert_eq!(page.call("POST", &unlock, &tried).await.1["open"], true);
    let (status, _) = page
        .call("POST", &unlock, &json!({ "password": "a\nb" }))
        .await;
    assert_eq!(status, 400);

    let (status, ended) = page.call("DELETE", &one, &NOBODY).await;
    assert_eq!((status, &ended["still"]), (200, &json!([])), "{ended}");
    assert_eq!(page.call("DELETE", &one, &NOBODY).await.0, 404);
}

/// What the agent wants run: `sudo` is in it and never gets its turn, so that no test asks for a password.
const WANTED: &str = "if false; then sudo true; fi; sh fix.sh; exit 3";

/// A model that wants [`WANTED`] run, and then says that it waits.
fn wanting() -> (String, Requests) {
    http_server(|request| {
        let text = if request.body.contains("tool_result") {
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":"I wait for it."}),
                "end_turn",
            )
        } else {
            let input = json!({ "run": WANTED, "outside": "it is broken" }).to_string();
            reply(
                &json!({"type":"tool_use","id":"c1","name":"shell","input":{}}),
                &json!({"type":"input_json_delta","partial_json":input}),
                "tool_use",
            )
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    })
}

/// The last of `events`, which is a question, and the event's number.
fn asked(events: &[Value]) -> (u64, Value) {
    let last = events.last().unwrap();
    assert_eq!(last["want"]["kind"], "run", "{last}");
    (last["seq"].as_u64().unwrap(), last.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_an_agent_may_not_run_the_person_runs_and_it_hears_the_end() {
    let (model, requests) = wanting();
    let (post, at, code) = deck_with(model).await;
    let (other, own) = (key_of(&at), own());
    let mut page = post.browser(&other, &own).await;
    let step = step_at(now_ms());
    let digits = code.digits(step).unwrap();
    assert_eq!(tries(&mut page, &other, step, &digits).await["is"], "in");

    let script = at.machine.work().join("fix.sh");
    std::fs::write(&script, "echo old").unwrap();
    at.machine.open("s1", "native").await;
    assert_eq!(at.machine.say("s1", "o1", "mend it").await, 200);
    let (seq, first) = asked(&at.machine.read("s1", 0, is("asked")).await);
    assert_eq!(first["want"]["command"], WANTED);
    assert_eq!(first["want"]["files"][0]["text"], "echo old");

    // Nobody but a terminal says that it runs, or how it ended.
    let runs = json!({ "do": "answer", "ask": first["id"], "value": { "run": "t1" } });
    let ran = json!({ "do": "ran", "command": "x", "exit": 0, "printed": "" });
    for (id, order) in [("o2", runs), ("o3", ran)] {
        assert_eq!(at.machine.order("s1", id, order).await.0, 400);
    }

    // What was read is not what would run: the question comes again.
    std::fs::write(&script, "echo by-hand $((40 + 2))").unwrap();
    let wanted = |ask: &Value| {
        // The command of the call counts for nothing.
        json!({ "session": "s1", "ask": ask["id"], "command": "sudo x", "cols": 90, "rows": 20 })
    };
    let (status, said) = page.call("POST", "terminals", &wanted(&first)).await;
    assert_eq!(status, 409, "{said}");
    let (seq, second) = asked(&at.machine.read("s1", seq, is("asked")).await);
    assert!(
        second["want"]["files"][0]["text"]
            .as_str()
            .unwrap()
            .contains("by-hand")
    );

    let (status, opened) = page.call("POST", "terminals", &wanted(&second)).await;
    assert_eq!(
        (status, &opened["command"]),
        (200, &json!(WANTED)),
        "{opened}"
    );
    assert_eq!(
        (&opened["locked"], &opened["ask"]),
        (&json!(true), &second["id"])
    );
    let (_, again) = page.call("POST", "terminals", &wanted(&second)).await;
    assert_eq!(
        again["id"], opened["id"],
        "the same for whoever presses too"
    );

    let one = format!("terminals/{}", opened["id"].as_str().unwrap());
    let looks = looks(&mut page, &one).await;
    let unlock = format!("{one}/unlock");
    for (password, opens) in [("wrong", false), ("right", true)] {
        let given = json!({ "password": password });
        assert_eq!(page.call("POST", &unlock, &given).await.1["open"], opens);
    }
    until(&mut page, looks, "by-hand 42").await;
    let events = at.machine.read("s1", seq, is("shown")).await;
    let answered = events.iter().find(|event| event["event"] == "answered");
    assert_eq!(answered.unwrap()["value"], json!({ "run": opened["id"] }));
    let shown = events.last().unwrap().to_string();
    assert!(
        shown.contains("by-hand 42") && shown.contains("\"exit\":3"),
        "{shown}"
    );

    // The model is told, and the question is closed for everybody.
    at.machine
        .read("s1", seq, |event| {
            let bodies = requests.lock().unwrap();
            let hears = bodies
                .iter()
                .any(|request| request.body.contains("by-hand 42"));
            event["event"] == "ended" && hears
        })
        .await;
    let (status, _) = page.call("POST", "terminals", &wanted(&second)).await;
    assert_eq!(status, 409);
}
