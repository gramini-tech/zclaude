//! The link between machines: every daemon has a line to each other one, so that one deck shows
//! and leads the teams of all of them.
//!
//! | file | what is in it |
//! |---|---|
//! | [`book`] | which machines there are, from the vault |
//! | [`key`], [`tls`] | who is at the other end |
//! | [`line`] | one other machine: the line on which it is asked, and what it last said |
//! | [`keeper`] | dialling, being dialled, and dialling again |
//! | [`served`] | what another machine may ask of this one |
//! | [`facts`] | what this machine is and has room for |
//! | [`start`] | a new team, on the machine that has room for it |
//!
//! A machine asks another on a line that either of them dialled. One that nobody can dial (behind
//! NAT, or listening to itself alone) is given its orders on lines that it dialled itself.

pub mod book;
pub mod facts;
pub mod keeper;
pub mod key;
pub mod line;
pub mod served;
pub mod start;
pub mod tls;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use http::{Request, Response, Uri};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use rustls::ServerConfig;
use serde_json::{Value, json};

use crate::model::api::{ApiError, ErrorKind};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::server::{Body, Router, said};
use crate::router::sessions::piles::Shows;
use book::{Book, Peer};
use key::{Own, Public};
use line::Line;

/// The version of what machines ask of each other. A deck shows a machine with a lower one and
/// says that it needs an update.
pub const API: u32 = 1;

/// What the lines are kept with. Tests are quicker.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// The wait before dialling again, doubled up to `most_ms`.
    pub first_ms: u64,
    pub most_ms: u64,
    /// How long a machine that was reached has to reach back before it is offered a line.
    pub offer_ms: u64,
    /// How often the list of machines is looked at.
    pub look_ms: u64,
}

impl Pace {
    pub const USUAL: Self = Self {
        first_ms: 1_000,
        most_ms: 60_000,
        offer_ms: 5_000,
        look_ms: 5_000,
    };
}

/// The daemon's side of the links.
pub struct Links {
    home: Home,
    env: Env,
    pace: Pace,
    state: Mutex<State>,
    /// The keys that are taken, looked up in the middle of a handshake.
    known: Arc<RwLock<HashSet<Public>>>,
    /// How many other machines follow this one's changes: they are no reason to look more often.
    followed_by: AtomicUsize,
}

#[derive(Default)]
struct State {
    book: Option<Book>,
    own: Option<(Own, Arc<ServerConfig>)>,
    /// By the machine's id.
    lines: HashMap<String, Arc<Line>>,
    /// Why there is no key.
    fault: Option<String>,
}

impl Links {
    #[must_use]
    pub fn new(home: Home, env: Env, pace: Pace) -> Self {
        Self {
            home,
            env,
            pace,
            state: Mutex::default(),
            known: Arc::default(),
            followed_by: AtomicUsize::new(0),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether anybody looks at a deck here: a page, an editor, a terminal.
    fn is_watched(&self, router: &Router) -> bool {
        router.control.events.followers() > self.followed_by.load(Ordering::Relaxed)
    }

    /// The machine called `name`, and its line where it is another one.
    fn find(&self, name: &str) -> Option<(Peer, Option<Arc<Line>>)> {
        let state = self.state();
        let peer = state.book.as_ref()?.named(name)?.clone();
        let line = state.lines.get(&peer.machine).map(Arc::clone);
        Some((peer, line))
    }

    /// `GET machines`: this machine, then the others, each with what it last said and when.
    pub async fn machines(&self, router: &Arc<Router>) -> Value {
        let (me, lines, fault) = {
            let state = self.state();
            let mut lines: Vec<Arc<Line>> = state.lines.values().map(Arc::clone).collect();
            lines.sort_by_key(|line| {
                let peer = line.peer();
                (peer.label, peer.machine)
            });
            (
                state.book.as_ref().map(|book| book.me.clone()),
                lines,
                state.fault.clone(),
            )
        };
        let (id, label) = me.map_or_else(
            || {
                (
                    "here".to_owned(),
                    crate::sync::state::this_machine(&self.home),
                )
            },
            |me| (me.machine, me.label),
        );
        let mut all = vec![json!({
            "id": id, "label": label, "me": true, "up": true,
            "seen_ms": crate::model::time::now_ms(), "why": fault, "is": served::machine(router).await,
        })];
        all.extend(lines.iter().map(|line| line.row()));
        // What a surface proposes for a new team.
        let most = start::with_most_room(&all).and_then(|row| row.get("id").cloned());
        json!({ "api": API, "machines": all, "most_room": most })
    }

    /// Pass a call on to the machine called `name`, and its answer back as it comes.
    pub async fn pass(
        &self,
        router: &Arc<Router>,
        name: &str,
        rest: &str,
        mut request: Request<Incoming>,
    ) -> Response<Body> {
        let Some((peer, line)) = self.find(name) else {
            return said(Err(ApiError::not_found(format!(
                "There is no machine {name:?} here."
            ))
            .with_hint("`cdeck machines` lists them.")));
        };
        let shows = Shows::of(request.uri().query());
        let Ok(uri) = there(rest, request.uri()) else {
            return said(Err(ApiError::invalid("that is not a path")));
        };
        let Some(line) = line else {
            *request.uri_mut() = uri;
            return served::answer(router, request).await;
        };
        let mut asked = Request::builder().method(request.method()).uri(uri);
        for name in ["content-type", "range", "last-event-id"] {
            if let Some(value) = request.headers().get(name) {
                asked = asked.header(name, value);
            }
        }
        let body = request.into_body().map_err(std::io::Error::other);
        let answer = match asked.body(body.boxed_unsync()) {
            Ok(asked) => line.ask(asked).await,
            Err(error) => Err(error.to_string()),
        };
        match answer {
            Ok(answer) => shows.dressed(handed_on(answer)),
            Err(why) => said(Err(ApiError::new(
                ErrorKind::Upstream,
                format!("{} does not answer: {why}.", peer.label),
            )
            .with_hint(
                "Its teams go on there; `cdeck machines` shows when it was last seen.",
            ))),
        }
    }
}

/// The same call as the other machine reads it.
fn there(rest: &str, here: &Uri) -> Result<Uri, http::uri::InvalidUri> {
    let query = here.query().map(|query| format!("?{query}"));
    let query = query.unwrap_or_default();
    format!("http://cdeck/__cdeck/api/{rest}{query}").parse()
}

/// Another machine's answer for a page of this one: its body as it comes, and nothing that a
/// page would run.
fn handed_on(answer: Response<Incoming>) -> Response<Body> {
    let (head, body) = answer.into_parts();
    let mut out = Response::new(body.map_err(std::io::Error::other).boxed_unsync());
    *out.status_mut() = head.status;
    for name in [
        http::header::CONTENT_TYPE,
        http::header::CONTENT_LENGTH,
        http::header::CONTENT_RANGE,
    ] {
        if let Some(value) = head.headers.get(&name) {
            out.headers_mut().insert(name, value.clone());
        }
    }
    crate::router::control::never_a_page(out.headers_mut());
    out
}
