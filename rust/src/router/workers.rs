//! What the worker of a session may ask of the daemon, beside a model and its stream
//! (`sessions::work`): places, logins, code, and what that session has used. All of it is about its own session.

use std::ops::ControlFlow;
use std::sync::Arc;

use http::header::AUTHORIZATION;
use http::{Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use serde_json::json;

use super::control::send;
use super::server::{Body, Router, WORK, api, fail, json_body, said};
use super::sessions::Sessions;
use super::sessions::http::{Asked, answer as about_a_session};
use crate::session::ids::SessionId;
use crate::terminal::kept::answers_a_holder;
use crate::wire::over::is_call;

/// Where a browser opens its socket on the machine that it runs on.
const NEAR: &str = "/__cdeck/near";
const WORKERS: &str = "only that session's worker may ask this";

/// Hold the line of a program that shows a ticket: the worker of a session, or the holder of a terminal.
pub(super) async fn attend(
    router: &Router,
    worker: Option<SessionId>,
    request: Request<Incoming>,
) -> Response<Body> {
    let answer = match (&router.sessions, worker) {
        (Some(sessions), Some(id)) if is_call(&request) && request.uri().path() == WORK => {
            Some(super::sessions::answer_worker(sessions, id, request).await)
        }
        _ => holds(router, request).await,
    };
    answer.unwrap_or_else(|| {
        fail(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "this takes the ticket of a session's worker or of a terminal's holder",
        )
    })
}

/// Hold the line of a terminal's holder, or one on which somebody looks at it.
async fn holds(router: &Router, request: Request<Incoming>) -> Option<Response<Body>> {
    let given = request.headers().get(AUTHORIZATION)?;
    let given = given.to_str().ok()?.strip_prefix("Bearer ")?.to_owned();
    let all = router.terminals.as_ref()?;
    answers_a_holder(all, &given, request).await
}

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

/// Answer whoever shows by a key of their own who they are, and not by the router's token: a browser, or
/// a worker, which may ask about its own session. Every other request goes on.
pub async fn answer(
    router: &Arc<Router>,
    mut request: Request<Incoming>,
    path: &str,
    worker: Option<SessionId>,
) -> ControlFlow<Response<Body>, Request<Incoming>> {
    if let Some(links) = router.links.as_ref().filter(|_| path == NEAR) {
        return ControlFlow::Break(links.takes_a_browser_near(router, &mut request));
    }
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
        Some(about) => match &router.links {
            Some(links) => links.about_a_session(router, about, request).await,
            None => about_a_session(about.0, about.1, request).await,
        },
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
