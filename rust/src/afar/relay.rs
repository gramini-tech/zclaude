//! The way through the relay, which passes sealed messages between whoever is signed in as the same
//! person and can read none of them. It is a socket that every machine opens outwards, so none needs
//! an open port.
//!
//! ```text
//! the other end (32 bytes) | line (4 bytes) | part (1 byte) | bytes
//! ```
//!
//! On the way out that is whom it is for, on the way in whom it is from: the relay writes that itself.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::{BufMut as _, Bytes, BytesMut};
use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::{RequestBuilder, StatusCode, Upgraded};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout_at};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::model::paths::{hex, unhex};
use crate::model::{cipher, web};

const ADDRESS: usize = 32;
/// The longest that one message may be. The relay passes no longer one on.
const LONGEST: usize = 1 << 20;
/// The relay answers this one without waking, so it costs nothing.
pub(super) const PING: &str = "ping";
const EVERY: Duration = Duration::from_secs(30);
/// Nothing was heard for so long: what lies between has forgotten the socket.
const SILENT: Duration = Duration::from_secs(45);
const DIALS: Duration = Duration::from_secs(10);

/// A machine's public half on a line, or what the relay calls a browser.
pub type Address = [u8; ADDRESS];

/// What a message is to its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// A browser begins one: the first message of [`super::noise`].
    Browser,
    /// Another machine begins one: what follows is their TLS.
    Machine,
    Says,
    Ends,
}

const PARTS: [(Part, u8); 4] = [
    (Part::Browser, 0),
    (Part::Machine, 1),
    (Part::Says, 2),
    (Part::Ends, 3),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub other: Address,
    pub line: u32,
    pub part: Part,
    pub bytes: Bytes,
}

impl Packet {
    fn to_bytes(&self) -> Bytes {
        let part = PARTS.iter().find(|(part, _)| *part == self.part);
        let mut out = BytesMut::with_capacity(ADDRESS + 5 + self.bytes.len());
        out.put_slice(&self.other);
        out.put_u32(self.line);
        out.put_u8(part.map_or(u8::MAX, |(_, byte)| *byte));
        out.put_slice(&self.bytes);
        out.freeze()
    }

    pub(super) fn of(mut message: Bytes) -> Option<Self> {
        let (other, rest) = message.split_first_chunk::<ADDRESS>()?;
        let ([a, b, c, d, part], _) = rest.split_first_chunk()?;
        let (part, _) = PARTS.iter().find(|(_, byte)| byte == part)?;
        Some(Self {
            other: *other,
            line: u32::from_be_bytes([*a, *b, *c, *d]),
            part: *part,
            bytes: message.split_off(ADDRESS + 5),
        })
    }
}

/// What goes to the relay.
#[derive(Debug)]
pub enum Out {
    Packet(Packet),
    /// Every browser signs in to Google again before it gets here.
    SignsOut,
}

/// What comes from it.
#[derive(Debug, PartialEq, Eq)]
pub enum In {
    Packet(Packet),
    There(Address),
    Gone(Address),
}

/// What the relay says itself: who is there at the start, who came, who went.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Told {
    There(Vec<Who>),
    Came(Who),
    Gone(String),
}

#[derive(Deserialize)]
struct Who {
    key: String,
}

fn address_of(hex: &str) -> Option<Address> {
    unhex(hex)?.try_into().ok()
}

fn told(text: &str) -> Vec<In> {
    let of = |who: &Who| address_of(&who.key).map(In::There);
    match serde_json::from_str(text) {
        Ok(Told::There(all)) => all.iter().filter_map(of).collect(),
        Ok(Told::Came(one)) => of(&one).into_iter().collect(),
        Ok(Told::Gone(key)) => address_of(&key).map(In::Gone).into_iter().collect(),
        Err(_) => Vec::new(),
    }
}

/// Who dials.
pub struct Me<'a> {
    pub key: Address,
    pub label: &'a str,
    /// The fleet's id, and what it is called.
    pub fleet: (&'a str, &'a str),
}

/// Why there is no way through the relay.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the relay is not reached ({0})")]
    Away(String),
    #[error("the relay lets this sign-in in no more")]
    Out,
    #[error("the relay answers {0}")]
    Odd(u16),
}

fn away(why: impl std::fmt::Display) -> Refused {
    Refused::Away(why.to_string())
}

/// A socket to the relay.
pub struct Socket(WebSocketStream<Upgraded>);

/// What a socket is asked for with.
fn asks(address: &str, token: &str, me: &Me<'_>) -> Result<RequestBuilder, Refused> {
    let http = web::client().http1_only().connect_timeout(DIALS);
    let odd: [u8; 16] = cipher::random().map_err(away)?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("key", &hex(&me.key))
        .append_pair("label", me.label)
        .append_pair("fleet", me.fleet.0)
        .append_pair("name", me.fleet.1)
        .finish();
    let asked = http
        .build()
        .map_err(away)?
        .get(format!("{address}/relay?{query}"));
    let heads = [
        ("connection", "Upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", &STANDARD.encode(odd)),
    ];
    let asked = asked.bearer_auth(token);
    Ok(heads
        .into_iter()
        .fold(asked, |asked, (name, value)| asked.header(name, value)))
}

const fn is_let_in(status: StatusCode) -> Result<(), Refused> {
    match status {
        StatusCode::SWITCHING_PROTOCOLS => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Refused::Out),
        other => Err(Refused::Odd(other.as_u16())),
    }
}

/// Open one at `address` with the sign-in's `token`.
///
/// # Errors
///
/// The relay is not reached, or refuses.
pub async fn dial(address: &str, token: &str, me: &Me<'_>) -> Result<Socket, Refused> {
    let asked = asks(address, token, me)?.send();
    let answer = timeout_at(Instant::now() + DIALS, asked).await;
    let answer = answer.map_err(away)?.map_err(away)?;
    is_let_in(answer.status())?;
    let stream = answer.upgrade().await.map_err(away)?;
    let socket = WebSocketStream::from_raw_socket(stream, Role::Client, Some(limits()));
    Ok(Socket(socket.await))
}

pub(super) fn limits() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(LONGEST))
        .max_frame_size(Some(LONGEST))
}

impl Out {
    pub(super) fn to_message(&self) -> Message {
        match self {
            Self::Packet(packet) => Message::Binary(packet.to_bytes()),
            Self::SignsOut => Message::text("sign-out"),
        }
    }
}

impl Socket {
    /// Pass on what `says` has, and give `hears` what comes, until the socket ends. Why it did.
    pub async fn runs(self, mut says: mpsc::Receiver<Out>, mut hears: impl FnMut(In)) -> Refused {
        let (mut to, mut from) = self.0.split();
        let mut beats = interval(EVERY);
        beats.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let sends = async {
            loop {
                let message = tokio::select! {
                    Some(out) = says.recv() => out.to_message(),
                    _ = beats.tick() => Message::text(PING),
                };
                if let Err(why) = to.send(message).await {
                    return away(why);
                }
            }
        };
        let reads = async {
            loop {
                match timeout_at(Instant::now() + SILENT, from.next()).await {
                    Ok(Some(Ok(Message::Binary(bytes)))) => {
                        Packet::of(bytes)
                            .map(In::Packet)
                            .into_iter()
                            .for_each(&mut hears);
                    }
                    Ok(Some(Ok(Message::Text(text)))) => {
                        told(&text).into_iter().for_each(&mut hears);
                    }
                    // The connection below it may stay open for long after this.
                    Ok(Some(Ok(Message::Close(_))) | None) => return away("it hung up"),
                    Ok(Some(Ok(_))) => {}
                    Ok(Some(Err(why))) => return away(why),
                    Err(_) => return away("it is silent"),
                }
            }
        };
        tokio::select! {
            why = sends => why,
            why = reads => why,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_is_read_as_it_was_written_and_a_short_one_is_none() {
        let packet = Packet {
            other: [7; 32],
            line: 70_000,
            part: Part::Ends,
            bytes: Bytes::from_static(b"over"),
        };
        let written = packet.to_bytes();
        assert_eq!(written.len(), 41);
        assert_eq!(Packet::of(written.slice(..36)), None);
        assert_eq!(Packet::of(written), Some(packet));
    }

    #[test]
    fn what_the_relay_says_of_the_others_is_read_and_anything_else_is_nothing() {
        let (one, two) = ("01".repeat(32), "ff".repeat(32));
        let text = format!(r#"{{"there":[{{"key":"{one}","label":"den"}},{{"key":"ff"}}]}}"#);
        assert_eq!(told(&text), [In::There([1; 32])]);
        assert_eq!(
            told(&format!(r#"{{"came":{{"key":"{two}"}}}}"#)),
            [In::There([255; 32])]
        );
        assert_eq!(
            told(&format!(r#"{{"gone":"{two}"}}"#)),
            [In::Gone([255; 32])]
        );
        assert_eq!(told("pong"), []);
        assert_eq!(told(&format!(r#"{{"gone":"{}"}}"#, "é".repeat(32))), []);
    }
}
