//! The way through the relay: kept as long as the fleet is signed in at its browser deck. Browsers come
//! in on it, and machines that cannot reach each other.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, ReadHalf};
use tokio::sync::mpsc;

use super::Links;
use super::book::Peer;
use super::pace::Wait;
use crate::afar::noise::public_of;
use crate::afar::relay::{Address, In, Me, Out, Packet, Part, Refused, dial};
use crate::fleet::depot::Depot;
use crate::fleet::offsite::Offsite;
use crate::model::time::now_ms;
use crate::router::server::Router;

/// So many messages wait for the socket before whoever has more waits with them.
pub(super) const WAITING: usize = 32;
/// So many of one line wait here. Its other end keeps to less.
const UNREAD: usize = 512;
/// How much of a machine's line goes in one message.
const PIECE: usize = 60 << 10;

/// One line, by who is at its other end and its number.
pub(super) type At = (Address, u32);

/// The socket that stands.
pub(super) struct Relayed {
    says: mpsc::Sender<Out>,
    lines: Mutex<HashMap<At, mpsc::Sender<Bytes>>>,
    there: Mutex<HashSet<Address>>,
}

/// What this machine knows of its way through the relay.
#[derive(Default)]
pub(super) struct Way {
    is: Option<Arc<Relayed>>,
    /// Since when it is as it is.
    since_ms: i64,
    fault: Option<String>,
}

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// This end of a line through the relay. The line ends with it.
pub(super) struct Carried {
    relay: Arc<Relayed>,
    at: At,
}

impl Carried {
    fn packet(&self, part: Part, bytes: Bytes) -> Out {
        let (other, line) = self.at;
        Out::Packet(Packet {
            other,
            line,
            part,
            bytes,
        })
    }

    /// Whether anybody is there for it.
    pub(super) async fn says(&self, bytes: Bytes) -> bool {
        self.relay
            .says
            .send(self.packet(Part::Says, bytes))
            .await
            .is_ok()
    }

    /// Say all that `from` has.
    async fn says_all(&self, from: &mut ReadHalf<DuplexStream>) {
        let mut piece = vec![0; PIECE];
        while let Ok(size) = from.read(&mut piece).await {
            let read = piece.get(..size).filter(|read| !read.is_empty());
            let Some(read) = read.map(Bytes::copy_from_slice) else {
                return;
            };
            if !self.says(read).await {
                return;
            }
        }
    }
}

/// A line as a stream of bytes, which ends when either end does.
fn as_stream(carried: Carried, mut hears: mpsc::Receiver<Bytes>) -> DuplexStream {
    let (near, far) = tokio::io::duplex(PIECE);
    tokio::spawn(async move {
        let (mut from, mut to) = tokio::io::split(far);
        let gives = async {
            while let Some(bytes) = hears.recv().await {
                if to.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = gives => {}
            () = carried.says_all(&mut from) => {}
        }
    });
    near
}

impl Drop for Carried {
    fn drop(&mut self) {
        // Where it is not in the list any more, the other end has hung up itself.
        if held(&self.relay.lines).remove(&self.at).is_some() {
            let _ = self
                .relay
                .says
                .try_send(self.packet(Part::Ends, Bytes::new()));
        }
    }
}

impl Relayed {
    pub(super) fn new(says: mpsc::Sender<Out>) -> Arc<Self> {
        Arc::new(Self {
            says,
            lines: Mutex::default(),
            there: Mutex::default(),
        })
    }

    /// A line at `at`. `None`: there is one.
    pub(super) fn line(self: &Arc<Self>, at: At) -> Option<(Carried, mpsc::Receiver<Bytes>)> {
        let (gives, hears) = mpsc::channel(UNREAD);
        let mut lines = held(&self.lines);
        if lines.contains_key(&at) {
            return None;
        }
        lines.insert(at, gives);
        drop(lines);
        let relay = Arc::clone(self);
        Some((Carried { relay, at }, hears))
    }

    /// What comes on a line that there is.
    pub(super) fn hears(&self, at: At, bytes: Bytes) {
        let mut lines = held(&self.lines);
        let is_heard = lines
            .get(&at)
            .is_some_and(|line| line.try_send(bytes).is_ok());
        if !is_heard {
            lines.remove(&at);
            drop(lines);
            let (other, line) = at;
            let over = Packet {
                other,
                line,
                part: Part::Ends,
                bytes: Bytes::new(),
            };
            // A socket with no room for it is about to end.
            let _ = self.says.try_send(Out::Packet(over));
        }
    }

    /// The other end is gone from that line.
    pub(super) fn hung_up(&self, at: At) {
        held(&self.lines).remove(&at);
    }

    fn forgets(&self, who: &Address) {
        held(&self.there).remove(who);
        held(&self.lines).retain(|(other, _), _| other != who);
    }

    /// Its lines end with it.
    pub(super) fn ends(&self) {
        held(&self.lines).clear();
        held(&self.there).clear();
    }
}

/// What another machine is called on the relay.
fn address_of(peer: &Peer) -> Option<Address> {
    peer.key().raw().map(public_of)
}

impl Links {
    fn way(&self) -> MutexGuard<'_, Way> {
        held(&self.way)
    }

    /// For the people at a deck: since when the way stands, or why there is none.
    pub(super) fn relay(&self) -> Value {
        let way = self.way();
        json!({ "up": way.is.is_some(), "since_ms": way.since_ms, "fault": way.fault })
    }

    fn way_is(&self, is: Option<Arc<Relayed>>, fault: Option<String>) {
        if let Some(why) = &fault {
            tracing::info!(%why, "the way to the browser deck ended");
        }
        *self.way() = Way {
            is,
            since_ms: now_ms(),
            fault,
        };
    }

    /// Hold the way for as long as the fleet is signed in.
    pub(super) async fn keeps_the_relay(self: Arc<Self>, router: Arc<Router>) {
        let mut renewed = self.renewed.subscribe();
        let mut wait = Wait::of(self.pace);
        loop {
            renewed.mark_unchanged();
            let at_a_deck = |is: &Arc<Offsite>| matches!(is.depot, Depot::Cloud(_));
            let Some(offsite) = self.offsite().filter(at_a_deck) else {
                self.way_is(None, None);
                let _ = renewed.changed().await;
                continue;
            };
            let since = Instant::now();
            let why = tokio::select! {
                why = self.on_the_relay(&offsite, &router) => why.to_string(),
                () = self.is_signed_in_otherwise(&offsite) => continue,
            };
            self.hangs_up(Some(why));
            wait.broke_after(since.elapsed()).await;
            wait.grows(false);
        }
    }

    fn hangs_up(&self, why: Option<String>) {
        if let Some(way) = self.way().is.take() {
            way.ends();
        }
        self.way_is(None, why);
    }

    async fn is_signed_in_otherwise(&self, offsite: &Arc<Offsite>) {
        let mut renewed = self.renewed.subscribe();
        while self.offsite().is_some_and(|now| Arc::ptr_eq(&now, offsite)) {
            let _ = renewed.changed().await;
        }
        self.hangs_up(None);
    }

    async fn on_the_relay(self: &Arc<Self>, offsite: &Offsite, router: &Arc<Router>) -> Refused {
        let away = |why: String| Refused::Away(why);
        let Depot::Cloud(cloud) = &offsite.depot else {
            return away("the fleet is at no browser deck".to_owned());
        };
        let token = match cloud.account.signed.token(None).await {
            Ok(token) => token,
            Err(fault) => return away(fault.to_string()),
        };
        let Some(kept) = self.kept() else {
            return away("this machine has no store yet".to_owned());
        };
        let key = kept.store.keys.line.raw().map(public_of);
        let head = &kept.held.head;
        let me = Me {
            key: key.unwrap_or_default(),
            label: &kept.book.me.is.label,
            fleet: (&head.fleet, &head.name),
        };
        let address = &cloud.account.sign_in().place.address;
        let socket = match dial(address, &token, &me).await {
            Ok(socket) => socket,
            Err(why) => return why,
        };
        let (says, out) = mpsc::channel(WAITING);
        let relay = Relayed::new(says);
        self.way_is(Some(Arc::clone(&relay)), None);
        socket
            .runs(out, |heard| {
                self.hears_from_the_relay(&relay, router, heard);
            })
            .await
    }

    fn hears_from_the_relay(
        self: &Arc<Self>,
        relay: &Arc<Relayed>,
        router: &Arc<Router>,
        said: In,
    ) {
        let Packet {
            other,
            line,
            part,
            bytes,
        } = match said {
            In::Packet(packet) => packet,
            In::There(who) => {
                held(&relay.there).insert(who);
                // A machine that could not be reached may be now.
                return self.dials_again(&who);
            }
            In::Gone(who) => return relay.forgets(&who),
        };
        let at = (other, line);
        match part {
            Part::Says => relay.hears(at, bytes),
            Part::Ends => relay.hung_up(at),
            Part::Browser | Part::Machine => {
                let Some((carried, hears)) = relay.line(at) else {
                    return;
                };
                let (links, serves) = (Arc::clone(self), Arc::clone(router));
                tokio::spawn(async move {
                    if part == Part::Browser {
                        links
                            .greets_a_browser(&serves, carried, hears, &bytes)
                            .await;
                    } else {
                        links.accept(as_stream(carried, hears), &serves).await;
                    }
                });
            }
        }
    }

    fn dials_again(&self, who: &Address) {
        let state = self.state();
        let mut lines = state.lines.values();
        if let Some(line) = lines.find(|line| address_of(&line.peer()).as_ref() == Some(who)) {
            line.show();
        }
    }

    /// A stream to the machine `peer` through the relay, if it is there.
    pub(super) async fn through_the_relay(&self, peer: &Peer) -> Option<DuplexStream> {
        let relay = self.way().is.clone()?;
        let other = address_of(peer).filter(|other| held(&relay.there).contains(other))?;
        let line = u32::from_be_bytes(crate::model::cipher::random().ok()?);
        let (carried, hears) = relay.line((other, line))?;
        let begins = carried.packet(Part::Machine, Bytes::new());
        relay.says.send(begins).await.ok()?;
        Some(as_stream(carried, hears))
    }

    /// Every browser signs in to Google once more before it gets to the relay.
    pub(super) async fn signs_browsers_out(&self) {
        let relay = self.way().is.clone();
        if let Some(relay) = relay {
            let _ = relay.says.send(Out::SignsOut).await;
        }
    }
}
