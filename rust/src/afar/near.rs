//! A socket from a browser on this very machine, for when the relay is not there. It carries what the
//! relay carries, so both ends go on as they are.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt as _, StreamExt as _};
use http::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::upgrade::{OnUpgrade, on};
use hyper_util::rt::TokioIo;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::relay::{Out, PING, Packet, limits};
use crate::model::cipher::sha1;

/// What RFC 6455 has a server add to the browser's key, so that no cache answers in its place.
const SALT: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn accepts(asked: &HeaderMap) -> Option<HeaderValue> {
    let is = |name, value: &str| {
        let said = asked.get(name).and_then(|said| said.to_str().ok());
        said.is_some_and(|said| said.eq_ignore_ascii_case(value))
    };
    if !is(UPGRADE, "websocket") || !is(SEC_WEBSOCKET_VERSION, "13") {
        return None;
    }
    let key = asked.get(SEC_WEBSOCKET_KEY)?.as_bytes();
    HeaderValue::try_from(STANDARD.encode(sha1(&[key, SALT].concat()))).ok()
}

/// A socket that stands as soon as its answer has gone out.
pub struct Near(OnUpgrade);

/// What to answer a browser that asks for a socket, and the socket. `None`: it asks for something else.
pub fn stands<B: Default>(request: &mut Request<Incoming>) -> Option<(Response<B>, Near)> {
    let accept = accepts(request.headers())?;
    let mut answer = Response::new(B::default());
    *answer.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    answer.headers_mut().extend([
        (CONNECTION, HeaderValue::from_static("Upgrade")),
        (UPGRADE, HeaderValue::from_static("websocket")),
        (SEC_WEBSOCKET_ACCEPT, accept),
    ]);
    Some((answer, Near(on(request))))
}

/// What comes on a socket.
enum Came {
    Packet(Packet),
    Ping,
    Nothing,
    Over,
}

fn read<E>(message: Option<Result<Message, E>>) -> Came {
    match message {
        Some(Ok(Message::Binary(bytes))) => Packet::of(bytes).map_or(Came::Nothing, Came::Packet),
        Some(Ok(Message::Text(text))) if text.as_str() == PING => Came::Ping,
        Some(Ok(Message::Close(_)) | Err(_)) | None => Came::Over,
        Some(Ok(_)) => Came::Nothing,
    }
}

impl Near {
    /// Pass on what `says` has, and give `hears` what comes, until the browser hangs up.
    pub async fn runs(self, mut says: mpsc::Receiver<Out>, mut hears: impl FnMut(Packet)) {
        let Ok(stream) = self.0.await else { return };
        let stream = TokioIo::new(stream);
        let socket = WebSocketStream::from_raw_socket(stream, Role::Server, Some(limits()));
        let (mut to, mut from) = socket.await.split();
        loop {
            let message = tokio::select! {
                Some(out) = says.recv() => out.to_message(),
                came = from.next() => match read(came) {
                    Came::Ping => Message::text("pong"),
                    Came::Packet(packet) => {
                        hears(packet);
                        continue;
                    }
                    Came::Nothing => continue,
                    Came::Over => return,
                },
            };
            if to.send(message).await.is_err() {
                return;
            }
        }
    }
}
