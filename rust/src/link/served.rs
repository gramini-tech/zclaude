//! What another machine may ask of this one: the calls of the fleet, and for a page there everything
//! about the teams here. Accounts, settings and the workers' calls are not among it.

use std::sync::Arc;

use http::{Method, Request, Response};
use hyper::body::Incoming;

use super::door::Door;
use crate::model::api::ApiError;
use crate::router::server::{Body, Router, api, said};
use crate::router::sessions::http::{Asked, answer as about_sessions};
use crate::wire::made::fleet_server::FleetServer;
use crate::wire::over::{answered, is_call};

/// `fleet`: what answers its calls; `None` where a page of this machine named it itself.
pub async fn answer(
    router: &Arc<Router>,
    fleet: Option<FleetServer<Door>>,
    request: Request<Incoming>,
) -> Response<Body> {
    if let Some(fleet) = fleet.filter(|_| is_call(&request)) {
        return answered(fleet, request).await;
    }
    let path = request.uri().path().to_owned();
    if let Some(sessions) = &router.sessions
        && let Some(asked) = Asked::of(request.method(), &path)
        && asked.worker_of().is_none()
    {
        return about_sessions(sessions, asked, request).await;
    }
    match (request.method(), path.as_str()) {
        // What its teams did, and what they used: both are read where they work.
        (&Method::GET, "/__cdeck/api/sessions" | "/__cdeck/api/stats") => {
            api(router, request, &path).await
        }
        _ => said(Err(ApiError::not_found(
            "another machine cannot ask that here",
        ))),
    }
}
