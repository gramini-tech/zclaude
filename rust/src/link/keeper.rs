//! Keeping a line to every machine. Each one is asked on a line of its own; whoever can dial
//! does, and a machine that was reached and does not reach back within a few seconds is offered a
//! line on which it may ask. Dead lines are found by the pings of HTTP/2.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::ServerConfig;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};

use super::book::{Book, Peer};
use super::door::Door;
use super::key::{Own, Public};
use super::line::Line;
use super::pace::Wait;
use super::tls::{self, Way};
use super::{Links, Pace, served};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::server::{Body, Router};
use crate::sync::secrets::Secrets;
use crate::wire::made::fleet_server::FleetServer;
use crate::wire::over::{MOST, Over};

pub(super) const PING: Duration = Duration::from_secs(15);
const PING_ANSWER: Duration = Duration::from_secs(10);
/// How often a key that could not be read is tried again.
const AGAIN: Duration = Duration::from_secs(30);
/// What may be on its way: a busy team's log must not wait for another's.
const STREAM_WINDOW: u32 = 1 << 20;
const LINE_WINDOW: u32 = 8 << 20;

/// `router` with its lines to the other machines, which are kept from here on.
pub fn begin(mut router: Router, home: &Home) -> Arc<Router> {
    let links = Arc::new(Links::new(home.clone(), Env::process(), Pace::USUAL));
    router.links = Some(Arc::clone(&links));
    let router = Arc::new(router);
    tokio::spawn(keep(links, Arc::clone(&router)));
    router
}

/// Keep the lines of `router` until the task is dropped.
pub async fn keep(links: Arc<Links>, router: Arc<Router>) {
    let told = tokio::spawn(Arc::clone(&links).tell_of_itself(Arc::clone(&router)));
    let chosen = tokio::spawn(Arc::clone(&links).choose());
    let roused = tokio::spawn(Arc::clone(&links).dial_after_sleep());
    let _all = [told, chosen, roused].map(Task);
    let mut stamp = None;
    let mut asked = Instant::now();
    loop {
        let now = std::fs::metadata(super::book::path(&links.home))
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        // The key may be shut in until the person has signed in.
        let again = links.state().fault.is_some() && asked.elapsed() > AGAIN;
        if now != stamp || again {
            stamp = now;
            asked = Instant::now();
            let of = Arc::clone(&links);
            let read = crate::model::pool::begin(move || of.read()).await;
            match read {
                Ok(read) => links.set(read, &router),
                Err(error) => tracing::error!(%error, "the list of machines was not read"),
            }
        }
        tokio::time::sleep(Duration::from_millis(links.pace.look_ms)).await;
    }
}

/// Ends with whoever holds it.
struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The list of machines and this one's key, or why there is none.
type Read = Option<(Book, Result<Own, String>)>;

impl Links {
    fn read(&self) -> Read {
        let book = Book::read(&self.home)?;
        let secrets = Secrets {
            home: &self.home,
            env: &self.env,
        };
        let own = crate::sync::devices::stored_key(&secrets)
            .map_err(|error| error.to_string())
            .and_then(|key| key.ok_or_else(|| "this machine has no key".to_owned()))
            .and_then(|key| Own::of(&key))
            .and_then(|own| {
                if own.public.to_text() == book.me.key {
                    Ok(own)
                } else {
                    Err("the vault holds another key of this machine".to_owned())
                }
            });
        Some((book, own))
    }

    fn set(self: &Arc<Self>, read: Read, router: &Arc<Router>) {
        let (book, own) = match read {
            Some((book, own)) => (Some(book), own),
            None => (None, Err(String::new())),
        };
        let own = own.and_then(|own| Ok((self.answers_with(&own)?, own)));
        let (own, fault) = match own {
            Ok((config, own)) => (Some((own, config)), None),
            Err(why) => (None, book.is_some().then_some(why)),
        };
        if let Some(why) = &fault {
            tracing::warn!(%why, "no line to another machine");
        }
        let with_key = book.as_ref().filter(|_| own.is_some());
        let peers = with_key.map_or_else(Vec::new, |book| book.peers.clone());
        let keys = peers.iter().filter_map(|peer| Public::from_text(&peer.key));
        *self.known.write().unwrap_or_else(PoisonError::into_inner) = keys.collect();
        let me = book.as_ref().map_or(super::HERE, |book| &book.me.machine);
        self.news.call_me(me);
        self.keep_lines(peers, router);
        let mut state = self.state();
        (state.book, state.own, state.fault) = (book, own, fault);
        drop(state);
        self.line_moved();
        router.control.events.emit(json!({ "kind": "machine" }));
    }

    /// How this machine is dialled: by whoever has a key that is known then.
    fn answers_with(&self, own: &Own) -> Result<Arc<ServerConfig>, String> {
        let known = Arc::clone(&self.known);
        let is_taken = move |key: &Public| {
            let known = known.read().unwrap_or_else(PoisonError::into_inner);
            known.contains(key)
        };
        tls::dialled(own, is_taken).map_err(|error| error.to_string())
    }

    /// A line to each of `peers`, and none to anybody else.
    fn keep_lines(self: &Arc<Self>, peers: Vec<Peer>, router: &Arc<Router>) {
        let machines: Vec<String> = peers.iter().map(|peer| peer.machine.clone()).collect();
        self.news.keep(&machines);
        let mut state = self.state();
        let lines = &mut state.lines;
        lines.retain(|id, line| {
            let key = line.peer().key;
            let stays = peers.iter().any(|p| p.machine == *id && p.key == key);
            if !stays {
                line.end();
            }
            stays
        });
        for peer in peers {
            if let Some(line) = lines.get(&peer.machine) {
                line.is_now(&peer);
                continue;
            }
            let line = Arc::new(Line::new(peer.clone()));
            lines.insert(peer.machine, Arc::clone(&line));
            let (all, router) = (Arc::clone(self), Arc::clone(router));
            tokio::spawn(async move {
                line.while_known(all.attend(&line, &router)).await;
            });
        }
    }

    /// Everything about one other machine, for as long as it is known.
    async fn attend(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>) {
        let mut wait = Wait::of(self.pace);
        let mut up_since: Option<Instant> = None;
        loop {
            if line.is_up() {
                up_since.get_or_insert_with(Instant::now);
            } else {
                if let Some(since) = up_since.take() {
                    wait.broke_after(since.elapsed()).await;
                }
                self.ask_on_a_new_one(line, router).await;
            }
            self.offer(line, router).await;
            if line.is_up() && line.is_served() {
                line.moved.notified().await;
                continue;
            }
            tokio::select! {
                () = line.moved.notified() => {}
                () = tokio::time::sleep(wait.now) => {}
            }
            wait.grows(line.has_come());
        }
    }

    async fn ask_on_a_new_one(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>) {
        // The other side may have dialled meanwhile.
        if line.is_up() {
            return;
        }
        match self.dial(line, Way::Ask).await {
            Ok(stream) => self.asking(line, router, stream).await,
            Err(why) => line.failed(why),
        }
    }

    /// A machine that was reached and does not reach back is given a line to ask on.
    async fn offer(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>) {
        let is_wanted = || line.is_up() && !line.is_served();
        if !is_wanted() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(self.pace.offer_ms)).await;
        if is_wanted()
            && let Ok(stream) = self.dial(line, Way::Serve).await
        {
            self.serving(line, router, stream);
        }
    }

    /// Ask on `stream` from now on, and follow what changes there.
    pub(super) async fn asking<S>(
        self: &Arc<Self>,
        line: &Arc<Line>,
        router: &Arc<Router>,
        stream: S,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let shaken = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
            .timer(TokioTimer::new())
            .keep_alive_interval(PING)
            .keep_alive_timeout(PING_ANSWER)
            .keep_alive_while_idle(true)
            .initial_stream_window_size(STREAM_WINDOW)
            .initial_connection_window_size(LINE_WINDOW)
            .handshake::<_, Body>(TokioIo::new(stream))
            .await;
        let (send, connection) = match shaken {
            Ok(both) => both,
            Err(error) => return line.failed(error.to_string()),
        };
        let n = line.take(send.clone());
        self.line_moved();
        let (links, line, router) = (Arc::clone(self), Arc::clone(line), Arc::clone(router));
        tokio::spawn(async move {
            let ends = async {
                tokio::select! {
                    ended = connection => {
                        if let Err(error) = ended {
                            line.failed(format!("the line broke ({error})"));
                        }
                    }
                    () = links.hears(&line, &router, n, Over(send)) => {}
                }
            };
            line.while_known(ends).await;
            if line.lose(n) {
                links.line_moved();
                let id = line.peer().machine;
                router
                    .control
                    .events
                    .emit(json!({ "kind": "machine", "machine": id }));
            }
        });
    }
}

impl Links {
    /// Answer what the machine asks on `stream`, until one of them ends it.
    pub(super) fn serving<S>(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (line, router) = (Arc::clone(line), Arc::clone(router));
        let fleet = FleetServer::new(Door {
            links: Arc::clone(self),
        })
        .max_decoding_message_size(MOST);
        tokio::spawn(async move {
            let _serving = line.serving();
            let answers = service_fn(move |request| {
                let (router, fleet) = (Arc::clone(&router), fleet.clone());
                async move {
                    Ok::<_, std::convert::Infallible>(
                        served::answer(&router, Some(fleet), request).await,
                    )
                }
            });
            let connection = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .timer(TokioTimer::new())
                .keep_alive_interval(PING)
                .keep_alive_timeout(PING_ANSWER)
                .initial_stream_window_size(STREAM_WINDOW)
                .initial_connection_window_size(LINE_WINDOW)
                .serve_connection(TokioIo::new(stream), answers);
            line.while_known(async {
                if let Err(error) = connection.await {
                    tracing::debug!(%error, "a line ended");
                }
            })
            .await;
        });
    }
}
