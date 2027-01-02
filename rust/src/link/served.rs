//! Who answers a call: this machine, another one, or this one for another: the calls of the fleet, and
//! for a page there everything about the teams here. Accounts, settings and the workers' calls are not
//! among it.

use std::sync::Arc;

use http::{Method, Request, Response};
use hyper::body::Incoming;

use super::Links;
use super::door::Door;
use super::enter::ENTERS;
use super::passes::ENTER;
use super::terminals::{AREA, hear_who, is_about};
use crate::model::api::ApiError;
use crate::router::server::{Body, Router, api, json_body, said};
use crate::router::sessions::Sessions;
use crate::router::sessions::http::{Asked, answer as about_sessions};
use crate::wire::made::fleet_server::FleetServer;
use crate::wire::over::{answered, is_call};

impl Links {
    /// A call of a surface of this machine. What is about more than this one is answered here.
    pub async fn called(
        self: &Arc<Self>,
        router: &Arc<Router>,
        mut request: Request<Incoming>,
        path: &str,
    ) -> Response<Body> {
        self.knows_by_pass(&mut request);
        let rest = path.strip_prefix("/__cdeck/api/").unwrap_or_default();
        let (area, rest) = rest.split_once('/').unwrap_or((rest, ""));
        match (request.method(), area, rest.split_once('/')) {
            (&Method::GET, "machines", None) => said(Ok(self.machines())),
            (&Method::POST, "start", None) => match json_body(request).await {
                Ok(open) => said(self.start(router, open).await),
                Err(refused) => refused,
            },
            (_, "fleet", _) => self.about_the_fleet(router, rest, request).await,
            (_, "inbox", _) => self.about_the_inbox(rest, request).await,
            (&Method::POST, AREA, _) if rest == ENTER => {
                self.lets_a_window_in(router, request).await
            }
            (_, AREA, _) => self.about_terminals(router, rest, request).await,
            (_, "browsers", _) => self.about_browsers(router, rest, request).await,
            (_, "at", Some((machine, rest))) => {
                let machine = crate::model::js::decode_uri_component(machine);
                self.pass(router, &machine, rest, request).await
            }
            _ => api(router, request, path).await,
        }
    }
}

impl Links {
    /// A call about a session here, which may go on on another machine.
    pub(crate) async fn about_a_session(
        self: &Arc<Self>,
        router: &Arc<Router>,
        (sessions, asked): (&Arc<Sessions>, Asked),
        request: Request<Incoming>,
    ) -> Response<Body> {
        match asked {
            Asked::Move(id) => self.moves(router, &id, request).await,
            asked => about_sessions(sessions, asked, request).await,
        }
    }
}

/// What another machine may ask of this one. `fleet`: what answers its calls; `None` where a page of this machine named it itself.
pub async fn answer(
    router: &Arc<Router>,
    links: &Arc<Links>,
    fleet: Option<FleetServer<Door>>,
    mut request: Request<Incoming>,
) -> Response<Body> {
    let path = request.uri().path().to_owned();
    if fleet.is_some() {
        hear_who(&mut request);
    }
    let asked = path.strip_prefix("/__cdeck/api/").unwrap_or_default();
    if is_about(asked) {
        let (_, rest) = asked.split_once('/').unwrap_or_default();
        return links.about_terminals(router, rest, request).await;
    }
    if let Some(fleet) = fleet.filter(|_| is_call(&request)) {
        return answered(fleet, request).await;
    }
    let about = Asked::of(request.method(), &path).filter(|asked| asked.worker_of().is_none());
    if let Some((sessions, asked)) = router.sessions.as_ref().zip(about) {
        return links
            .about_a_session(router, (sessions, asked), request)
            .await;
    }
    if let Some(rest) = asked.strip_prefix("fleet/")
        && request.method() == Method::POST
    {
        return match json_body(request).await {
            Ok(body) if rest == ENTERS => said(links.counts_for(router, body).await),
            Ok(body) => said(links.answered_from_afar(rest, &body)),
            Err(refused) => refused,
        };
    }
    match (request.method(), asked) {
        // What its teams did, what they used, and what changes there: all three are read where they work.
        (&Method::GET, "sessions" | "stats" | "events") => api(router, request, &path).await,
        _ => said(Err(ApiError::not_found(
            "another machine cannot ask that here",
        ))),
    }
}
