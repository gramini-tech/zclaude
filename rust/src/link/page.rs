//! A browser on its line, as this machine answers it: what it may call, and who it is.

use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use http::{Method, Request, Response};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::sync::mpsc;

use super::Links;
use super::enter::Begun;
use super::relayed::Carried;
use crate::afar::calls::answer;
use crate::afar::noise::{Asked, Line, Pair};
use crate::fleet::entries::Kind;
use crate::model::api::{ApiError, ErrorKind};
use crate::model::paths::hex;
use crate::model::time::now_ms;
use crate::router::server::{Body, Router, said};
use crate::router::workers::called;
use crate::wire::over;

/// What both ends say before their line, so that one made for something else is none.
const BEFORE: &[u8] = b"cdeck line 1";
/// What the daemon and the browser's calls have between them in memory.
const ROOM: usize = 64 << 10;
const API: &str = "/__cdeck/api/";

/// What a browser may call, by the first word of the path and the way it is called. Accounts, keys,
/// settings and the machines of the fleet are the console's.
const OPEN: [(&str, &[Method]); 11] = [
    ("browsers", &[Method::GET, Method::POST]),
    ("folder", &[Method::GET]),
    ("harnesses", &[Method::GET]),
    ("inbox", &[Method::GET, Method::POST]),
    ("machines", &[Method::GET]),
    ("projects", &[Method::GET]),
    ("sessions", &[Method::GET, Method::POST]),
    ("start", &[Method::POST]),
    ("stats", &[Method::GET]),
    ("terminals", &[Method::GET, Method::POST, Method::DELETE]),
    ("events", &[Method::GET]),
];

/// Whether a browser that was let in may call that. `rest`: what follows `/__cdeck/api/`.
fn may(method: &Method, rest: &str) -> bool {
    let (area, below) = rest.split_once('/').unwrap_or((rest, ""));
    if area == "at" {
        // The same of another machine, and not through it to a third.
        let there = below.split_once('/').map(|(_, rest)| rest);
        return there.is_some_and(|rest| !rest.starts_with("at/") && may(method, rest));
    }
    if rest == "fleet" {
        return method == Method::GET;
    }
    let open = OPEN.iter().find(|(name, _)| *name == area);
    open.is_some_and(|(_, methods)| methods.contains(method))
}

/// A browser on its line.
pub(super) struct Visit {
    /// Its public key, as the fleet's store names it.
    pub key: String,
    /// What no other line has in common with this one.
    pub line: [u8; 32],
    pub begun: Mutex<Begun>,
}

/// Who calls, for the calls that are about that browser itself.
#[derive(Clone)]
pub(super) struct By(pub String);

impl Visit {
    pub(super) fn begun(&self) -> std::sync::MutexGuard<'_, Begun> {
        self.begun.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Links {
    /// The browser that says `hello`, where it was let in.
    pub(super) fn knows_who_says(&self, hello: &[u8]) -> bool {
        let asked = self
            .own_pair()
            .and_then(|own| Asked::of(&own, BEFORE, hello));
        asked.is_some_and(|asked| self.has_let_in(&hex(&asked.by)))
    }

    fn own_pair(&self) -> Option<Pair> {
        let kept = self.kept()?;
        Pair::of_seed(kept.store.keys.seed())
    }

    /// Answer whoever begins a line with `hello`, and serve them on it until it ends.
    pub(super) async fn greets_a_browser(
        self: &Arc<Self>,
        router: &Arc<Router>,
        carried: Carried,
        hears: mpsc::Receiver<Bytes>,
        hello: &[u8],
    ) {
        let asked = self
            .own_pair()
            .and_then(|own| Asked::of(&own, BEFORE, hello));
        let Some(asked) = asked else {
            return;
        };
        let key = hex(&asked.by);
        let Some((reply, line)) = asked.answered(&[]) else {
            return;
        };
        if !carried.says(reply.into()).await {
            return;
        }
        let visit = Arc::new(Visit {
            key,
            line: line.name,
            begun: Mutex::default(),
        });
        let works =
            self.serves_a_browser(router, &visit, line, hears, |sealed| carried.says(sealed));
        if self.has_let_in(&visit.key) {
            self.sees(router, &visit.key).await;
            works.await;
        } else if let Ok(_place) = self.gate.try_acquire() {
            works.await;
        }
    }

    pub(super) fn has_let_in(&self, key: &str) -> bool {
        let kept = self.kept();
        kept.is_some_and(|kept| kept.held.entries.browser(key, now_ms()).is_some())
    }

    /// Write down that the browser was here, once a day.
    async fn sees(self: &Arc<Self>, router: &Arc<Router>, key: &str) {
        let now = now_ms();
        let browser = self
            .kept()
            .and_then(|kept| kept.held.entries.browser(key, now));
        let seen = browser.and_then(|browser| browser.seen(now));
        let seen = seen.and_then(|seen| serde_json::to_value(seen).ok());
        if let Some(seen) = seen {
            let written = self.change(router, vec![(Kind::Browser.of(key), Some(seen))]);
            if let Err(why) = written.await {
                tracing::warn!(%why, "when a browser was last here is not written down");
            }
        }
    }

    async fn serves_a_browser<F: Future<Output = bool>>(
        self: &Arc<Self>,
        router: &Arc<Router>,
        visit: &Arc<Visit>,
        line: Line,
        hears: mpsc::Receiver<Bytes>,
        says: impl Fn(Bytes) -> F,
    ) {
        let (near, far) = tokio::io::duplex(ROOM);
        let all = (Arc::clone(self), Arc::clone(router), Arc::clone(visit));
        let service = service_fn(move |request| {
            let (links, router, visit) = all.clone();
            async move {
                let answer = links.hears_a_browser(&router, &visit, request).await;
                Ok::<_, std::convert::Infallible>(answer)
            }
        });
        let serves = over::server().serve_connection(TokioIo::new(far), service);
        let talks = async {
            match over::client().handshake(TokioIo::new(near)).await {
                Ok((to, connection)) => tokio::select! {
                    () = answer(line, hears, says, to) => {}
                    _ = connection => {}
                },
                Err(why) => tracing::warn!(%why, "a browser's line was not served"),
            }
        };
        tokio::select! {
            () = talks => {}
            _ = serves => {}
            () = self.is_put_out(&visit.key) => {}
        }
    }

    /// Wait until a browser that is in is so no more.
    async fn is_put_out(&self, key: &str) {
        let mut renewed = self.renewed.subscribe();
        let mut was_in = self.has_let_in(key);
        while !was_in || self.has_let_in(key) {
            let _ = renewed.changed().await;
            was_in |= self.has_let_in(key);
        }
    }

    async fn hears_a_browser(
        self: &Arc<Self>,
        router: &Arc<Router>,
        visit: &Visit,
        mut request: Request<Incoming>,
    ) -> Response<Body> {
        let path = request.uri().path().to_owned();
        let rest = path.strip_prefix(API).unwrap_or_default();
        if rest == "browsers/enter" && request.method() == Method::POST {
            return self.enters(router, visit, request).await;
        }
        if !self.has_let_in(&visit.key) {
            return said(Err(ApiError::new(
                ErrorKind::Unknown,
                "This browser is not known here. Give the six digits.",
            )));
        }
        if !may(request.method(), rest) {
            return said(Err(ApiError::new(
                ErrorKind::Forbidden,
                "That is done in cdeck's console on a machine of the fleet.",
            )));
        }
        request.extensions_mut().insert(By(visit.key.clone()));
        called(router, request, &path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_leads_sessions_and_touches_no_account_key_or_machine() {
        let open = [
            ("GET", "machines"),
            ("POST", "start"),
            ("GET", "inbox"),
            ("POST", "inbox/t1/p1/answer"),
            ("GET", "sessions/t1/ui"),
            ("POST", "sessions/t1/orders"),
            ("POST", "at/den/sessions/t1/orders"),
            ("GET", "at/den/stats"),
            ("GET", "at/den/folder"),
            ("GET", "fleet"),
            ("GET", "browsers/me"),
            ("POST", "terminals/t1/line"),
            ("DELETE", "at/den/terminals/t1"),
        ];
        let shut = [
            ("POST", "fleet"),
            ("POST", "fleet/remove"),
            ("POST", "fleet/code"),
            ("GET", "fleet/"),
            ("GET", "profiles"),
            ("POST", "router"),
            ("GET", "state"),
            ("POST", "machines"),
            ("DELETE", "sessions/t1"),
            ("POST", "folder"),
            ("GET", "at/den"),
            ("GET", "at/den/profiles"),
            ("GET", "at/den/at/lab/sessions"),
            ("POST", "at/den/fleet/remove"),
            ("GET", ""),
            ("GET", "sessionsx"),
        ];
        let is_open = |(method, rest): &(&str, &str)| may(&method.parse().unwrap(), rest);
        let wrong: Vec<_> = open.iter().filter(|call| !is_open(call)).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        let wrong: Vec<_> = shut.iter().filter(|call| is_open(call)).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
