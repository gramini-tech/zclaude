//! What the person says to a session of a machine that does not answer waits in the inbox: that
//! machine reads it there once it is back, and hands it on. So every surface can send what it has
//! wherever the session is, and nobody has to keep it until then.

use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, Uri, header};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use serde::Deserialize as _;
use serde_json::{Value, json};

use super::writing::{Says, Written};
use crate::inbox::post::{PostId, RoomId};
use crate::link::book::Peer;
use crate::link::line::Line;
use crate::link::{Links, away, handed_on, roster};
use crate::model::api::{ErrorKind, Reply};
use crate::router::server::{Body, json_body, said};
use crate::router::sessions::Given;
use crate::session::ids::SessionId;
use crate::session::order::What;

/// A call with `body` to another machine.
fn with(uri: Uri, body: &Value) -> Request<Body> {
    let body = Full::new(Bytes::from(body.to_string()));
    let mut asked = Request::new(body.map_err(|never| match never {}).boxed_unsync());
    *asked.method_mut() = Method::POST;
    *asked.uri_mut() = uri;
    let json = HeaderValue::from_static("application/json");
    asked.headers_mut().insert(header::CONTENT_TYPE, json);
    asked
}

impl Links {
    /// Pass on an order for `session`, which is on the machine of `line`.
    pub(in crate::link) async fn orders_there(
        &self,
        (peer, line): (Peer, Arc<Line>),
        uri: Uri,
        session: SessionId,
        request: Request<Incoming>,
    ) -> Response<Body> {
        let body = match json_body(request).await {
            Ok(body) => body,
            Err(refused) => return refused,
        };
        match line.ask(with(uri, &body)).await {
            Ok(answer) => handed_on(answer),
            Err(why) => {
                let left = self.leaves_there(&peer, session, body).await;
                said(left.unwrap_or_else(|| Err(away(&peer, &why))))
            }
        }
    }

    /// Leave it in the inbox, where that is a place for it.
    async fn leaves_there(&self, peer: &Peer, session: SessionId, body: Value) -> Option<Reply> {
        let (written, body) = self.as_written(peer, session, &body)?;
        match self.writes_down(self.inbox()?, written, body).await {
            Ok(_) => Some(Ok(json!({ "taken": false }))),
            // A question that this machine has not heard of.
            Err(error) if error.kind == ErrorKind::NotFound => None,
            refused => Some(refused),
        }
    }

    /// The order as somebody would write it in the inbox. `None`: it is a command, or for a child,
    /// whose words go through its lead.
    fn as_written(&self, at: &Peer, to: SessionId, body: &Value) -> Option<(Written, Value)> {
        let given = Given::deserialize(body).ok()?;
        let (written, says) = match given.what {
            What::Say { content } if self.has_main(at, &to) => {
                let room = RoomId(to.0);
                (Written::Message(room), json!({ "content": content }))
            }
            What::Answer { ask, value } => {
                let asked = PostId::of_ask(ask.as_str());
                let value = json!({ "value": value });
                (Written::About(asked, Says::Answer), value)
            }
            _ => return None,
        };
        let mut body = json!({ "id": given.id, "at": given.at });
        if let (Value::Object(body), Value::Object(says)) = (&mut body, says) {
            body.extend(says);
        }
        Some((written, body))
    }

    fn has_main(&self, at: &Peer, session: &SessionId) -> bool {
        let machines = roster::of(&self.machines());
        let machine = machines.iter().find(|one| one.id == at.machine);
        machine.is_some_and(|one| one.is.mains().any(|main| main.opened.id == *session))
    }
}
