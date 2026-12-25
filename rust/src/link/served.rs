//! What another machine may ask of this one: everything about its teams, how it is, and to be
//! told when a team changed. Accounts, settings and the workers' calls are not among it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use futures_util::StreamExt as _;
use http::{Method, Request, Response};
use hyper::body::Incoming;
use serde_json::{Value, json};

use super::{Links, facts};
use crate::model::api::ApiError;
use crate::router::server::{Body, Router, api, feed, said};
use crate::router::sessions::http::{Asked, answer as about_sessions, off};
use crate::router::sessions::{door, shelf};

pub async fn answer(router: &Arc<Router>, request: Request<Incoming>) -> Response<Body> {
    let path = request.uri().path().to_owned();
    if let Some(sessions) = &router.sessions
        && let Some(asked) = Asked::of(request.method(), &path)
        && asked.worker_of().is_none()
    {
        return about_sessions(sessions, asked, request).await;
    }
    let rest = path.strip_prefix("/__cdeck/api/").unwrap_or_default();
    match (request.method(), rest) {
        (&Method::GET, "machine") => said(Ok(machine(router).await)),
        (&Method::GET, "events") => changes(router),
        // What its teams did, and what they used: both are read where they work.
        (&Method::GET, "sessions" | "stats") => api(router, request, &path).await,
        _ => said(Err(ApiError::not_found(
            "another machine cannot ask that here",
        ))),
    }
}

/// What this machine is, how much room it has, and its teams.
pub(super) async fn machine(router: &Arc<Router>) -> Value {
    let home = router.home.clone();
    let sessions = router.sessions.clone();
    let read = off(move || {
        let facts = facts::read();
        let mut is = facts.said();
        if let (Some(is), Some(home)) = (is.as_object_mut(), home) {
            let home = crate::model::paths::Home::at(home);
            is.insert("teams".to_owned(), shelf::list(&home).into());
            let (at_work, waiting) = sessions.map_or((0, 0), |sessions| sessions.at_work());
            is.insert(
                "room".to_owned(),
                json!(door::room(at_work, waiting, &facts)),
            );
        }
        Ok(is)
    });
    read.await.unwrap_or(Value::Null)
}

/// Counts a machine that follows this one, as long as it does.
struct Following(Arc<Links>);

impl Following {
    fn new(links: &Arc<Links>) -> Self {
        links.followed_by.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(links))
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.0.followed_by.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The changes of this machine's teams. What it hears from others stays here.
fn changes(router: &Router) -> Response<Body> {
    let following = router.links.as_ref().map(Following::new);
    let changes = futures_util::stream::unfold(
        (router.control.events.subscribe(), following),
        |(mut events, following)| async move {
            loop {
                match events.recv().await {
                    Ok(event) if event.get("kind") == Some(&json!("session")) => {
                        let line = Bytes::from(format!("data: {event}\n\n"));
                        return Some((line, (events, following)));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    feed(changes.boxed())
}
