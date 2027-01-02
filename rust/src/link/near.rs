//! A browser on this very machine, which comes here itself while the relay is not there. Only one that
//! was let in is answered: the digits are tried through the relay, behind a sign-in at Google.

use std::sync::Arc;

use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use tokio::sync::mpsc;

use super::Links;
use super::relayed::{Relayed, WAITING};
use crate::afar::near::stands;
use crate::afar::relay::{Packet, Part};
use crate::router::server::{Body, Router};

impl Links {
    /// Answer `request` with a socket, and serve whoever is at its other end until it is over.
    pub(crate) fn takes_a_browser_near(
        self: &Arc<Self>,
        router: &Arc<Router>,
        request: &mut Request<Incoming>,
    ) -> Response<Body> {
        let Some((answer, socket)) = stands(request) else {
            let mut answer = Response::new(Body::default());
            *answer.status_mut() = StatusCode::UPGRADE_REQUIRED;
            return answer;
        };
        let (links, router) = (Arc::clone(self), Arc::clone(router));
        tokio::spawn(async move {
            let (says, out) = mpsc::channel(WAITING);
            let way = Relayed::new(says);
            let hears = |packet| links.hears_from_near(&way, &router, packet);
            socket.runs(out, hears).await;
            way.ends();
        });
        answer
    }

    fn hears_from_near(self: &Arc<Self>, way: &Arc<Relayed>, router: &Arc<Router>, packet: Packet) {
        let at = (packet.other, packet.line);
        match packet.part {
            Part::Says => way.hears(at, packet.bytes),
            Part::Ends => way.hung_up(at),
            // Other machines have a port of their own here.
            Part::Machine => {}
            Part::Browser => {
                let Some((carried, hears)) = way.line(at) else {
                    return;
                };
                // Where it is not known the line is dropped, which hangs up.
                if self.knows_who_says(&packet.bytes) {
                    let (links, router) = (Arc::clone(self), Arc::clone(router));
                    tokio::spawn(async move {
                        let hello = &packet.bytes;
                        links.greets_a_browser(&router, carried, hears, hello).await;
                    });
                }
            }
        }
    }
}
