//! What the worker of a session may ask of the daemon, beside a model and its stream
//! (`sessions::work`): places, logins, code, and what that session has used. All of it is about its own session.

use std::ops::ControlFlow;
use std::sync::Arc;

use http::{Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use serde_json::json;

use super::control::send;
use super::server::{Body, Router, api, json_body, said};
use super::sessions::Sessions;
use super::sessions::http::{Asked, answer as about_a_session};
use crate::session::ids::SessionId;

const WORKERS: &str = "only that session's worker may ask this";

/// What a request asks about the sessions here, if it does.
pub fn about<'a>(
    router: &'a Router,
    request: &Request<Incoming>,
    path: &str,
) -> Option<(&'a Arc<Sessions>, Asked)> {
    let sessions = router.sessions.as_ref()?;
    Some((sessions, Asked::of(request.method(), path)?))
}

/// Whether it asks what the session `own` has used: all that its worker may know of the ledger.
fn is_own_use(request: &Request<Incoming>, path: &str, own: &SessionId) -> bool {
    path == "/__cdeck/api/stats"
        && request.method() == Method::GET
        && request.uri().query() == Some(&format!("session={own}"))
}

/// Answer what only a worker asks, or what this one may ask too; every other request goes on.
pub async fn answer(
    router: &Arc<Router>,
    request: Request<Incoming>,
    path: &str,
    worker: Option<SessionId>,
) -> ControlFlow<Response<Body>, Request<Incoming>> {
    let about = about(router, &request, path);
    let theirs = about.filter(|(_, asked)| asked.worker_of().is_some());
    if let Some((sessions, asked)) = theirs {
        if worker.as_ref() != asked.worker_of() {
            let why = json!({ "error": WORKERS });
            return ControlFlow::Break(send(StatusCode::UNAUTHORIZED, &why));
        }
        let answer = match (&asked, &router.links) {
            (Asked::Fleet(id), Some(links)) => match json_body(request).await {
                Ok(body) => said(links.asked_by(router, id, body).await),
                Err(refused) => refused,
            },
            _ => about_a_session(sessions, asked, request).await,
        };
        return ControlFlow::Break(answer);
    }
    if worker.is_some_and(|own| is_own_use(&request, path, &own)) {
        return ControlFlow::Break(api(router, request, path).await);
    }
    ControlFlow::Continue(request)
}

/// A call of somebody who may make it: about the sessions here, or about more than this machine.
pub(crate) async fn called(
    router: &Arc<Router>,
    request: Request<Incoming>,
    path: &str,
) -> Response<Body> {
    match about(router, &request, path) {
        // Those are a worker's, which has shown its ticket by now.
        Some((_, asked)) if asked.worker_of().is_some() => {
            send(StatusCode::FORBIDDEN, &json!({ "error": WORKERS }))
        }
        Some((sessions, asked)) => about_a_session(sessions, asked, request).await,
        None => beyond(router, request, path).await,
    }
}

/// An admitted call that may be for another machine.
async fn beyond(router: &Arc<Router>, request: Request<Incoming>, path: &str) -> Response<Body> {
    match &router.links {
        Some(links) => links.called(router, request, path).await,
        None => api(router, request, path).await,
    }
}
