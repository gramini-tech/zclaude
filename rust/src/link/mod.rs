//! The link between machines: every daemon has a line to each other one, so that one deck shows
//! and leads the teams of all of them.
//!
//! | file | what is in it |
//! |---|---|
//! | [`book`] | which machines there are, from the fleet's store |
//! | [`share`] | what this machine holds of the fleet, and the store as it travels |
//! | [`in_step`], [`fetch`] | the leader's new versions, and everybody's changes |
//! | [`files`] | the files that the machines share, fetched from each other |
//! | [`gate`], [`join`], [`find`] | a machine that asks to be let in, on both sides, and how it finds a fleet |
//! | [`knocks`] | who asks at any of them, and the answer |
//! | [`renew`], [`renewal`] | the logins, renewed for everybody by one machine |
//! | [`signing`], [`place`], [`offsite`], [`pick`] | the sign-in to Google, the store there, and a fleet picked up from it |
//! | [`copy`] | how the copy there stands, said by the machine that keeps it |
//! | [`leave`] | a machine that goes, or was taken out |
//! | [`calls`] | the daemon's calls about the fleet |
//! | [`key`], [`tls`] | who is at the other end |
//! | [`line`] | one other machine: the line on which it is asked, and what it last said |
//! | [`keeper`] | dialling, being dialled, and dialling again |
//! | [`known`] | which machines there are, and what each said |
//! | [`murmur`] | the news between two machines |
//! | [`own`] | what this machine says of itself |
//! | [`relayed`], [`page`] | the way through the relay, and a browser that comes in on it |
//! | [`enter`], [`browsers`], `rings` | how one is let in, which were, and how each is told something while it is closed |
//! | `passes` | a terminal window that has given the six digits |
//! | [`lead`] | whether it leads |
//! | [`door`], [`served`] | what another machine may call here, over gRPC, and for a page |
//! | [`pace`] | how often, how long |
//! | [`inbox`] | what is said between the person and the sessions, on every machine |
//! | [`facts`] | what this machine is and has room for |
//! | [`start`], [`placing`] | a new team, on the machine that has room for it, and its project there |
//! | `moves`, `arrivals` | a session that goes on on another machine, with the work in its folder |
//! | [`together`], [`who`], [`letters`] | what a main agent sees of the others, and what they write to each other |
//! | [`team`], [`newcomer`], [`fit`], [`roster`] | one that a main agent starts, on the machine that has what it needs |
//!
//! A machine asks another on a line that either of them dialled. One that nobody can dial (behind
//! NAT, or listening to itself alone) is given its orders on lines that it dialled itself.

mod arrivals;
pub mod book;
mod browsers;
mod calls;
mod choosing;
mod contents;
mod copy;
pub mod dial;
mod door;
mod enclosed;
mod enter;
pub mod facts;
mod fetch;
mod files;
mod find;
mod fit;
mod gate;
mod holds;
mod in_step;
mod inbox;
mod join;
pub mod keeper;
pub mod key;
mod knocks;
mod known;
mod lead;
mod leave;
mod letters;
pub mod line;
mod moves;
mod murmur;
mod near;
mod newcomer;
mod offsite;
pub mod own;
mod pace;
mod page;
mod parcel;
mod passes;
mod pick;
mod place;
mod placing;
mod relayed;
mod renew;
mod renewal;
mod rings;
pub(crate) mod roster;
pub mod served;
pub mod settle;
mod share;
mod signing;
pub mod start;
pub mod tailscale;
mod team;
mod terminals;
pub mod tls;
mod together;
mod usage;
mod who;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use http::{HeaderName, Request, Response, Uri};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, oneshot, watch};

use crate::fleet::entries::Kind;
use crate::fleet::rows::News;
use crate::inbox::chat::Chat;
use crate::mirror::Settled;
use crate::model::api::{ApiError, ErrorKind};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool;
use crate::model::router_state::hostname;
use crate::router::server::{Body, Router, said};
use crate::router::sessions::http::Asked;
use crate::router::sessions::piles::Shows;
use crate::router::sessions::shelf;
use book::Peer;
use join::Joining;
use key::Public;
use line::Line;
pub use pace::Pace;
use share::Kept;

/// The version of what machines ask of each other. A deck shows a machine with a lower one and
/// says that it needs an update.
pub const API: u32 = 1;

/// What this machine is called before it has a key.
const HERE: &str = "here";

fn locked(known: &RwLock<HashSet<Public>>) -> std::sync::RwLockReadGuard<'_, HashSet<Public>> {
    known.read().unwrap_or_else(PoisonError::into_inner)
}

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
    /// This machine's copy of the inbox, once it was read.
    inbox: watch::Sender<Option<Arc<Chat>>>,
    inbox_size: inbox::Size,
    /// The store was read anew.
    renewed: watch::Sender<()>,
    /// One reads the store at a time.
    reading: tokio::sync::Mutex<()>,
    /// Places for machines that are not known.
    gate: Semaphore,
    folder: Mutex<offsite::Folder>,
    /// Whoever holds it is the only one here that writes what is kept at Google, or ends it.
    writes_offsite: tokio::sync::Mutex<()>,
    way: Mutex<relayed::Way>,
    passes: passes::Passes,
    turns: renew::Turns,
    /// One session is started here at a time for the main agents, each after a look at what is left.
    starting: tokio::sync::Mutex<()>,
    /// Files that go along with them.
    ready: parcel::Ready,
    /// Tells the person beside the decks.
    notify: fn(&str),
}

#[derive(Default)]
struct State {
    kept: Option<Arc<Kept>>,
    /// By the machine's id.
    lines: HashMap<String, Arc<Line>>,
    /// Why there is no store.
    fault: Option<String>,
    /// What came of making this machine and the store the same.
    settled: Settled,
    /// The shared files.
    files: files::Files,
    /// Machines that ask to be let in here, by id: each waits for a yes or no.
    knocks: HashMap<String, oneshot::Sender<bool>>,
    /// This machine asks to be let in elsewhere, or did.
    joining: Option<Joining>,
    /// The fleet that this machine was in until another one took it out.
    taken_out_of: Option<String>,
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
            inbox: watch::Sender::new(None),
            inbox_size: inbox::Size::default(),
            renewed: watch::channel(()).0,
            reading: tokio::sync::Mutex::default(),
            gate: Semaphore::new(gate::MOST_AT_THE_GATE),
            folder: Mutex::default(),
            writes_offsite: tokio::sync::Mutex::default(),
            way: Mutex::default(),
            passes: passes::Passes::default(),
            turns: renew::Turns::default(),
            starting: tokio::sync::Mutex::default(),
            ready: parcel::Ready::default(),
            notify: |_| {},
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The machine called `name`, and its line where it is another one.
    fn find(&self, name: &str) -> Option<(Peer, Option<Arc<Line>>)> {
        let state = self.state();
        let peer = state.kept.as_ref()?.book.named(name)?.clone();
        let line = state.lines.get(&peer.machine).map(Arc::clone);
        Some((peer, line))
    }

    /// `GET machines`: this machine, then the others, each with what it last said and when; and when
    /// the person was last at a screen.
    pub fn machines(&self) -> Value {
        let (kept, lines, fault) = {
            let state = self.state();
            let mut lines: Vec<Arc<Line>> = state.lines.values().map(Arc::clone).collect();
            lines.sort_by_key(|line| {
                let peer = line.peer();
                (peer.is.label, peer.machine)
            });
            (state.kept.clone(), lines, state.fault.clone())
        };
        let (id, label) = kept.as_ref().map_or_else(
            || (HERE.to_owned(), hostname()),
            |kept| (kept.book.me.machine.clone(), kept.book.me.is.label.clone()),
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
            mark(row, leader.as_deref(), kept.as_deref());
        }
        facts::say_who_is_behind(&mut all);
        without_moved(&mut all);
        // What a surface proposes for a new team.
        let most = start::with_most_room(&all).and_then(|row| row.get("id").cloned());
        json!({ "api": API, "machines": all, "most_room": most, "you": self.you() })
    }

    /// Pass a call on to the machine called `name`, and its answer back as it comes.
    pub async fn pass(
        self: &Arc<Self>,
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
            return served::answer(router, self, None, request).await;
        };
        match Asked::of(request.method(), uri.path()) {
            Some(Asked::Order(id)) => self.orders_there((peer, line), uri, id, request).await,
            _ => shows.dressed(asks(&peer, &line, self.asked_there(request, uri)).await),
        }
    }
}

async fn asks(peer: &Peer, line: &Line, request: Request<Body>) -> Response<Body> {
    match line.ask(request).await {
        Ok(answer) => handed_on(answer),
        Err(why) => said(Err(away(peer, &why))),
    }
}

fn away(peer: &Peer, why: &str) -> ApiError {
    let message = format!("{} does not answer: {why}.", peer.is.label);
    ApiError::new(ErrorKind::Upstream, message)
        .with_hint("Its teams go on there; `cdeck machines` shows when it was last seen.")
}

/// What the fleet says of the machine of `row`: whether it leads, and the person's note about it.
fn mark(row: &mut Value, leader: Option<&str>, kept: Option<&Kept>) {
    let id = row["id"].as_str().unwrap_or_default().to_owned();
    row["leads"] = json!(leader == Some(&*id));
    let note = kept.and_then(|kept| kept.held.entries.get(&Kind::Note.of(id)));
    row["note"] = note.unwrap_or_default();
}

/// Leave out the sessions that went on as others, on whichever machine.
fn without_moved(machines: &mut [Value]) {
    let teams = machines
        .iter()
        .filter_map(|row| row.pointer("/is/teams")?.as_array());
    let moved = shelf::moved(teams.flatten());
    let lists = machines
        .iter_mut()
        .filter_map(|row| row.pointer_mut("/is/teams")?.as_array_mut());
    for teams in lists {
        teams.retain(|row| !shelf::went_on(row, &moved));
    }
}

/// The same call as the other machine reads it.
fn there(rest: &str, here: &Uri) -> Result<Uri, http::uri::InvalidUri> {
    let query = here.query().map(|query| format!("?{query}"));
    let query = query.unwrap_or_default();
    format!("http://cdeck/__cdeck/api/{rest}{query}").parse()
}

impl Links {
    /// The request as the other machine is asked it.
    fn asked_there(&self, request: Request<Incoming>, uri: Uri) -> Request<Body> {
        let (head, body) = request.into_parts();
        let mut asked = Request::new(body.map_err(std::io::Error::other).boxed_unsync());
        terminals::tell_who(self, &uri, &head.extensions, &mut asked);
        *asked.method_mut() = head.method;
        *asked.uri_mut() = uri;
        let names = ["content-type", "range", "last-event-id"].map(HeaderName::from_static);
        let given = |name: HeaderName| head.headers.get(&name).map(|value| (name, value.clone()));
        asked
            .headers_mut()
            .extend(names.into_iter().filter_map(given));
        asked
    }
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
        // A gRPC call that was refused before it began says so here.
        HeaderName::from_static("grpc-status"),
        HeaderName::from_static("grpc-message"),
    ] {
        if let Some(value) = head.headers.get(&name) {
            out.headers_mut().insert(name, value.clone());
        }
    }
    crate::router::control::never_a_page(out.headers_mut());
    out
}
