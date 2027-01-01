//! A browser at a terminal of a machine that it is not connected to, and everybody else, who gets none.

use bytes::{Buf as _, Bytes};
use prost::Message as _;
use serde_json::{Value, json};

use super::browser::{deck, key_of, own, tries};
use super::machines::{Joined, bring_in, is_up};
use crate::afar::frames::{Ask, Frame, What};
use crate::afar::testkit::Browser;
use crate::fleet::code::step_at;
use crate::model::time::now_ms;
use crate::router::tests::deck_contract::TOKEN;
use crate::terminal::ticket;
use crate::wire::made::{Drawn, Keys, Size, Typed, View, typed};

const NOBODY: Value = Value::Null;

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
    let wanted = json!({ "folder": b.machine.work(), "cols": 90, "rows": 20 });
    let (status, opened) = page.call("POST", &all, &wanted).await;
    assert_eq!(status, 200, "{opened}");
    let id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["by"], "Safari on iPhone", "{opened}");
    let one = format!("{all}/{id}");
    let looks = looks(&mut page, &one).await;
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
