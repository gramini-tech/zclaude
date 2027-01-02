//! `/__cdeck/api/fleet`: what a surface of this machine can ask and order about the fleet. Of these
//! calls another machine may make one: the answer to a machine that knocks here.

use std::sync::Arc;

use http::{Method, Request, Response};
use hyper::body::Incoming;
use serde_json::{Value, json};

use super::Links;
use crate::accounts::login_flow;
use crate::fleet::entries::{Entries, Kind};
use crate::model::api::{ApiError, Reply};
use crate::router::server::{Body, Router, json_body, said};

const KNOCKS: &str = "knocks/";

pub(super) fn text<'a>(body: &'a Value, of: &str) -> Option<&'a str> {
    let text = body.get(of)?.as_str()?.trim();
    Some(text).filter(|text| !text.is_empty())
}

fn is_yes(body: &Value, of: &str) -> bool {
    body.get(of) == Some(&Value::Bool(true))
}

fn none_knocks() -> ApiError {
    ApiError::not_found("That machine does not ask to join any more.")
}

/// What a machine that was taken out still knows, and the fleet has not replaced.
fn known_outside(entries: &Entries) -> Value {
    let known = entries.known_outside().into_iter();
    let known = known.map(|(key, by)| json!({ "what": key.to_string(), "by": by }));
    known.collect()
}

impl Links {
    /// `rest` is what follows `fleet/`.
    pub(super) async fn about_the_fleet(
        self: &Arc<Self>,
        router: &Arc<Router>,
        rest: &str,
        request: Request<Incoming>,
    ) -> Response<Body> {
        if self.kept().is_none() {
            // The daemon began a moment ago.
            self.read_again(router).await;
        }
        if request.method() == Method::GET && rest.is_empty() {
            return said(Ok(self.fleet()));
        }
        if request.method() != Method::POST {
            return said(Err(ApiError::not_found("no such endpoint")));
        }
        match json_body(request).await {
            Ok(body) => said(self.order(router, rest, &body).await),
            Err(refused) => refused,
        }
    }

    async fn order(self: &Arc<Self>, router: &Arc<Router>, rest: &str, body: &Value) -> Reply {
        if let Some(id) = rest.strip_prefix(KNOCKS) {
            return self.answer_knock(id, body).await;
        }
        match rest {
            "join" => {
                let name = text(body, "name");
                let name = name.ok_or_else(|| ApiError::invalid("Name the fleet."))?;
                self.join(router, name, text(body, "at")).await
            }
            "confirm" => {
                let is_same = is_yes(body, "yes");
                let is_asked = self.confirm(router, is_same);
                let none = || ApiError::conflict("Nothing waits for that here.");
                is_asked.then(|| json!({})).ok_or_else(none)
            }
            "add" => {
                let member = body.get("member").cloned();
                self.add(router, member.unwrap_or_default()).await
            }
            "remove" => self.remove(router, text(body, "name")).await,
            "leave" => self.leave(router).await,
            "note" => self.note(router, body).await,
            "key" => self.key(router, body).await,
            "server" => self.server(router, body).await,
            "code" => self.about_the_code(router, body).await,
            "drive" => self.about_place(router, false, body).await,
            "cloud" => self.about_place(router, true, body).await,
            "pick" => self.about_picking(router, body).await,
            _ => Err(ApiError::not_found("no such endpoint")),
        }
    }

    /// `GET fleet`. The machines themselves are what `GET machines` answers.
    fn fleet(&self) -> Value {
        let mut is = {
            let state = self.state();
            json!({
                "fault": state.fault, "taken_out_of": state.taken_out_of,
                "hindered": state.settled.hindered, "files": state.files.said(),
                "joining": state.joining.as_ref().map(super::join::Joining::said),
            })
        };
        if let (Some(kept), Some(is)) = (self.kept(), is.as_object_mut()) {
            let head = &kept.held.head;
            is.extend(
                [
                    ("id", json!(head.fleet)),
                    ("name", json!(head.name)),
                    ("version", json!([head.term, head.version])),
                    ("me", json!(kept.store.keys.id)),
                    ("leader", json!(self.leader())),
                    ("machines", json!(kept.book.peers.len() + 1)),
                    ("waiting", json!(kept.held.waiting.0.len())),
                    ("knocks", json!(self.knocking())),
                    ("copy", json!(self.copy())),
                    ("relay", self.relay()),
                    ("browsers", self.browsers(None)),
                    ("inbox_bytes", json!(self.inbox_bytes())),
                    ("signing", json!(login_flow::view(login_flow::GOOGLE))),
                    (
                        "has_passphrase",
                        json!(kept.held.entries.recovery().is_some()),
                    ),
                    ("known_outside", known_outside(&kept.held.entries)),
                    ("keys", super::holds::keys(&kept.held.entries)),
                    ("servers", super::holds::servers(&kept.held.entries)),
                    ("logins", super::holds::logins(&kept.held.entries)),
                ]
                .map(|(name, value)| (name.to_owned(), value)),
            );
        }
        is
    }

    /// Yes or no to a machine that knocks, here or at another one.
    async fn answer_knock(&self, id: &str, body: &Value) -> Reply {
        if self.decide(id, is_yes(body, "accept")) {
            return Ok(json!({}));
        }
        let knocks = self.knocking().into_iter();
        let mut at = knocks.filter(|knock| text(knock, "id") == Some(id));
        let at = at.find_map(|knock| text(&knock, "at").map(ToOwned::to_owned));
        let line = at.and_then(|at| self.find(&at)?.1);
        let line = line.ok_or_else(none_knocks)?;
        line.call("POST", &format!("fleet/{KNOCKS}{id}"), body)
            .await
    }

    /// The same from another machine, about one that knocks here.
    pub(super) fn answered_from_afar(&self, rest: &str, body: &Value) -> Reply {
        let id = rest.strip_prefix(KNOCKS).unwrap_or_default();
        let is_asked = self.decide(id, is_yes(body, "accept"));
        is_asked.then(|| json!({})).ok_or_else(none_knocks)
    }

    pub(super) fn named(&self, name: Option<&str>) -> Result<(String, String), ApiError> {
        let name = name.ok_or_else(|| ApiError::invalid("Name the machine."))?;
        let (peer, _) = self.find(name).ok_or_else(|| {
            ApiError::not_found(format!("There is no machine {name:?} here."))
                .with_hint("`cdeck machines` lists them.")
        })?;
        Ok((peer.machine, peer.is.label))
    }

    /// What every main agent is told about a machine before it uses it.
    async fn note(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let (id, label) = self.named(text(body, "machine"))?;
        let is_shared = is_yes(body, "shared");
        let text = text(body, "text");
        let note = (text.is_some() || is_shared)
            .then(|| json!({ "text": text.unwrap_or_default(), "shared": is_shared }));
        let done = self.change(router, vec![(Kind::Note.of(id), note.clone())]);
        done.await.map_err(ApiError::internal)?;
        Ok(json!({ "machine": label, "note": note }))
    }
}
