//! One other machine.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use http::{Request, Response};
use hyper::body::Incoming;
use hyper::client::conn::http2::SendRequest;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use super::book::Peer;
use crate::router::server::Body;
use crate::wire::over::Over;

pub struct Line {
    peer: Mutex<Peer>,
    /// The line on which it is asked, and its number: a newer one takes the place of an older.
    ask: Mutex<Option<(u64, SendRequest<Body>)>>,
    count: AtomicU64,
    /// On how many lines it asks this machine.
    served: AtomicUsize,
    /// It showed itself, so that dialling it again is worth it now.
    came: AtomicBool,
    /// Something of the above changed.
    pub(super) moved: Notify,
    said: Mutex<Said>,
    over: watch::Sender<bool>,
}

#[derive(Default)]
struct Said {
    /// When it was last heard of on a line to it.
    seen_ms: Option<i64>,
    /// Why it was not reached.
    why: Option<String>,
}

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Line {
    #[must_use]
    pub fn new(peer: Peer) -> Self {
        Self {
            peer: Mutex::new(peer),
            ask: Mutex::default(),
            count: AtomicU64::new(0),
            served: AtomicUsize::new(0),
            came: AtomicBool::new(false),
            moved: Notify::new(),
            said: Mutex::default(),
            over: watch::channel(false).0,
        }
    }

    #[must_use]
    pub fn peer(&self) -> Peer {
        held(&self.peer).clone()
    }

    /// It wrote itself down anew: perhaps it can be dialled now.
    pub(super) fn is_now(&self, peer: &Peer) {
        let mut held = held(&self.peer);
        if *held != *peer {
            *held = peer.clone();
            drop(held);
            self.show();
        }
    }

    pub(super) fn show(&self) {
        self.came.store(true, Ordering::SeqCst);
        self.moved.notify_one();
    }

    pub(super) fn has_come(&self) -> bool {
        self.came.swap(false, Ordering::SeqCst)
    }

    /// Whether it can be asked.
    #[must_use]
    pub fn is_up(&self) -> bool {
        self.over().is_some()
    }

    #[must_use]
    pub(super) fn is_served(&self) -> bool {
        self.served.load(Ordering::SeqCst) > 0
    }

    /// Ask on this line from now on.
    pub(super) fn take(&self, send: SendRequest<Body>) -> u64 {
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        *held(&self.ask) = Some((n, send));
        held(&self.said).why = None;
        self.moved.notify_one();
        n
    }

    /// Whether line `n` is still the one.
    pub(super) fn is_the(&self, n: u64) -> bool {
        held(&self.ask).as_ref().is_some_and(|(now, _)| *now == n)
    }

    /// Line `n` ended. Whether it was the one.
    pub(super) fn lose(&self, n: u64) -> bool {
        let mut ask = held(&self.ask);
        let was = ask.as_ref().is_some_and(|(now, _)| *now == n);
        if was {
            *ask = None;
        }
        drop(ask);
        self.moved.notify_one();
        was
    }

    /// It asks this machine as long as what is returned lives.
    pub(super) fn serving(&self) -> Serving<'_> {
        self.served.fetch_add(1, Ordering::SeqCst);
        self.show();
        Serving(self)
    }

    pub(super) fn failed(&self, why: String) {
        held(&self.said).why = Some(why);
    }

    pub(super) fn is_heard(&self) {
        held(&self.said).seen_ms = Some(crate::model::time::now_ms());
    }

    /// Its row in the list of machines; `is`: what is known of it, from whomever.
    pub(super) fn row(&self, mut is: Value) -> Value {
        let peer = self.peer();
        let up = self.is_up();
        if up && held(&self.said).seen_ms.is_some() {
            // Its line answers its pings.
            self.is_heard();
        }
        let said = held(&self.said);
        // Each team says where it is, and how old what it says may be.
        let teams = is.get_mut("teams").and_then(Value::as_array_mut);
        for team in teams.into_iter().flatten().filter_map(Value::as_object_mut) {
            let at = json!({
                "id": peer.machine, "label": peer.is.label, "up": up, "seen_ms": said.seen_ms,
            });
            team.insert("at".to_owned(), at);
        }
        json!({
            "id": peer.machine, "label": peer.is.label, "me": false, "up": up,
            "seen_ms": said.seen_ms, "why": said.why.as_ref().filter(|_| !up), "is": is,
        })
    }

    /// The line for calls of the fleet, while there is one.
    pub(super) fn over(&self) -> Option<Over> {
        let send = held(&self.ask).as_ref().map(|(_, send)| send.clone());
        send.filter(|send| !send.is_closed()).map(Over)
    }

    pub(super) async fn ask(&self, request: Request<Body>) -> Result<Response<Incoming>, String> {
        let Some(Over(mut send)) = self.over() else {
            let why = held(&self.said).why.clone();
            return Err(why.unwrap_or_else(|| "there is no line to it".to_owned()));
        };
        send.send_request(request)
            .await
            .map_err(|error| format!("the line broke ({error})"))
    }

    /// Take it for broken, so that it is dialled anew.
    pub(super) fn hang_up(&self) {
        *held(&self.ask) = None;
        self.show();
    }

    /// The machine was removed: whatever runs for it ends.
    pub(super) fn end(&self) {
        self.over.send_replace(true);
        *held(&self.ask) = None;
    }

    /// Run `work` until it is done or the machine was removed.
    pub(super) async fn while_known(&self, work: impl Future<Output = ()>) {
        let mut over = self.over.subscribe();
        tokio::select! {
            () = work => {}
            _ = over.wait_for(|over| *over) => {}
        }
    }
}

pub(super) struct Serving<'a>(&'a Line);

impl Drop for Serving<'_> {
    fn drop(&mut self) {
        self.0.served.fetch_sub(1, Ordering::SeqCst);
        self.0.moved.notify_one();
    }
}
