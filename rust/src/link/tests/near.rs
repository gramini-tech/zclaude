//! A browser on the machine itself, with no relay between them.

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::browser::{deck, held_by, key_of, own};
use super::machines::Joined;
use super::told::let_in;
use crate::afar::noise::Pair;
use crate::afar::testkit::Browser;
use crate::model::testkit::web_client;

/// The example of RFC 6455: a key, and how a server shows that it has read it.
const KEY: (&str, &str) = ("dGhlIHNhbXBsZSBub25jZQ==", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

/// A socket as a browser on the machine `at` opens it.
async fn socket(at: &Joined) -> WebSocketStream<TcpStream> {
    let place = at.machine.url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(place).await.unwrap();
    let asks = format!(
        "GET /__cdeck/near HTTP/1.1\r\nhost: {place}\r\nconnection: keep-alive, Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: 13\r\nsec-websocket-key: {}\r\n\r\n",
        KEY.0
    );
    stream.write_all(asks.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 101") && head.contains(KEY.1),
        "{head}"
    );
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}

async fn near(at: &Joined, own: &Pair) -> Option<Browser> {
    let (mut to, mut from) = socket(at).await.split();
    to.send(Message::text("ping")).await.unwrap();
    assert_eq!(from.next().await.unwrap().unwrap(), Message::text("pong"));
    let (there, mut goes) = mpsc::unbounded_channel();
    let (gives, comes) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(message) = goes.recv() => to.send(message).await.unwrap(),
                Some(Ok(message)) = from.next() => drop(gives.send(message)),
                else => return,
            }
        }
    });
    let other = key_of(at);
    held_by(own, (other, &other), there, comes).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_known_browser_leads_from_the_machine_itself_and_nobody_else_gets_a_word() {
    let (relay, at, code) = deck().await;
    let (_, _, known) = let_in(&relay, &at, &code).await;
    drop(relay);
    let mut page = near(&at, &known).await.unwrap();
    let (status, told) = page.call("GET", "browsers/me", &Value::Null).await;
    assert_eq!(status, 200, "{told}");
    assert!(told["machines"][0]["port"].is_u64(), "{told}");
    assert_eq!(page.call("GET", "profiles", &Value::Null).await.0, 403);
    assert!(near(&at, &own()).await.is_none());

    let plain = web_client().get(format!("{}/__cdeck/near", at.machine.url));
    assert_eq!(plain.send().await.unwrap().status(), 426);
}
