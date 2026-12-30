//! The link between machines: every daemon has a line to each other one, so that one deck shows
//! and leads the teams of all of them.
//!
//! | file | what is in it |
//! |---|---|
//! | [`book`] | which machines there are, from the vault |
//! | [`key`], [`tls`] | who is at the other end |
//! | [`line`] | one other machine: the line on which it is asked, and what it last said |
//! | [`keeper`] | dialling, being dialled, and dialling again |
//! | [`known`] | which machines there are, and what each said |
//! | [`murmur`] | the news between two machines |
//! | [`own`] | what this machine says of itself |
//! | [`lead`] | whether it leads |
//! | [`door`], [`served`] | what another machine may call here, over gRPC, and for a page |
//! | [`pace`] | how often, how long |
//! | [`facts`] | what this machine is and has room for |
//! | [`start`] | a new team, on the machine that has room for it |
//!
//! A machine asks another on a line that either of them dialled. One that nobody can dial (behind
//! NAT, or listening to itself alone) is given its orders on lines that it dialled itself.

pub mod book;
pub mod dial;
mod door;
pub mod facts;
pub mod keeper;
pub mod key;
mod known;
mod lead;
pub mod line;
mod murmur;
pub mod own;
mod pace;
pub mod served;
pub mod start;
pub mod tls;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use http::{Request, Response, Uri};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use rustls::ServerConfig;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::fleet::rows::News;
use crate::model::api::{ApiError, ErrorKind};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::server::{Body, Router, said};
use crate::router::sessions::piles::Shows;
use book::{Book, Peer};
use key::{Own, Public};
use line::Line;
pub use pace::Pace;

/// The version of what machines ask of each other. A deck shows a machine with a lower one and
/// says that it needs an update.
pub const API: u32 = 1;

/// What this machine is called while it is in no fleet.
const HERE: &str = "here";

/// The daemon's side of the links.
pub struct Links {
    home: Home,
    env: Env,
    pace: Pace,
    state: Mutex<State>,
    /// The keys that are taken, looked up in the middle of a handshake.
    known: Arc<RwLock<HashSet<Public>>>,
    news: Arc<News>,
    /// A line came or went.
    moved: watch::Sender<()>,
    /// The machine that leads.
    leads: watch::Sender<Option<String>>,
}

#[derive(Default)]
struct State {
    book: Option<Book>,
    own: Option<(Own, Arc<ServerConfig>)>,
    /// By the machine's id.
    lines: HashMap<String, Arc<Line>>,
    /// Why there is no key.
    fault: Option<String>,
    /// The daemon is about to end, so this machine leads no more.
    is_ending: bool,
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
            news: Arc::new(News::new(HERE, crate::model::time::now_ms().unsigned_abs())),
            moved: watch::channel(()).0,
            leads: watch::channel(None).0,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The machine called `name`, and its line where it is another one.
    fn find(&self, name: &str) -> Option<(Peer, Option<Arc<Line>>)> {
        let state = self.state();
        let peer = state.book.as_ref()?.named(name)?.clone();
        let line = state.lines.get(&peer.machine).map(Arc::clone);
        Some((peer, line))
    }

    /// `GET machines`: this machine, then the others, each with what it last said and when.
    pub fn machines(&self) -> Value {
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
                    HERE.to_owned(),
                    crate::sync::state::this_machine(&self.home),
                )
            },
            |me| (me.machine, me.label),
        );
        let leader = self.leader();
        let mut all = vec![json!({
            "id": id, "label": label, "me": true, "up": true,
            "seen_ms": crate::model::time::now_ms(), "why": fault, "is": self.is(&id),
        })];
        all.extend(
            lines
                .iter()
                .map(|line| line.row(self.is(&line.peer().machine))),
        );
        for row in &mut all {
            row["leads"] = json!(leader.is_some() && row["id"].as_str() == leader.as_deref());
        }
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
            return served::answer(router, None, request).await;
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
