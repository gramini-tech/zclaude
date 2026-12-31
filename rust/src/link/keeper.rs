//! Keeping a line to every machine. Each one is asked on a line of its own; whoever can dial
//! does, and a machine that was reached and does not reach back within a few seconds is offered a
//! line on which it may ask. Dead lines are found by the pings of HTTP/2.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};

use super::book::Peer;
use super::door::Door;
use super::line::Line;
use super::pace::Wait;
use super::share::Kept;
use super::tls::Way;
use super::{Links, Pace, served};
use crate::fleet::store;
use crate::mirror;
use crate::model::env::Env;
use crate::model::keychain::SystemKeychain;
use crate::model::paths::Home;
use crate::model::pool;
use crate::router::server::{Body, Router};
use crate::ui::notice;
use crate::wire::made::fleet_server::FleetServer;
use crate::wire::over::{MOST, Over};

pub(super) const PING: Duration = Duration::from_secs(15);
/// Whoever hangs up within this did not take the key.
const AT_ONCE: Duration = Duration::from_secs(5);
const PING_ANSWER: Duration = Duration::from_secs(10);
/// How often a store that could not be read is tried again.
const AGAIN: Duration = Duration::from_secs(30);
/// What may be on its way: a busy team's log must not wait for another's.
const STREAM_WINDOW: u32 = 1 << 20;
const LINE_WINDOW: u32 = 8 << 20;

/// `router` with its lines to the other machines, which are kept from here on.
/// `fleet`: the one that the daemon was started for.
pub fn begin(mut router: Router, home: &Home, fleet: Option<String>) -> Arc<Router> {
    let mut links = Links::new(home.clone(), Env::process(), Pace::USUAL);
    links.notify = notice::show;
    let links = Arc::new(links);
    router.links = Some(Arc::clone(&links));
    let router = Arc::new(router);
    if let Some(name) = fleet {
        tokio::spawn(Arc::clone(&links).is_started_for(Arc::clone(&router), name));
    }
    tokio::spawn(keep(links, Arc::clone(&router)));
    router
}

/// Everything that goes on beside the lines, for as long as it is held.
fn begun(links: &Arc<Links>, router: &Arc<Router>) -> [Task; 10] {
    let of = || (Arc::clone(links), Arc::clone(router));
    let (told, shared, called) = (of(), of(), of());
    let (renews, offsite, files, usage) = (of(), of(), of(), of());
    [
        tokio::spawn(told.0.tell_of_itself(told.1)),
        tokio::spawn(shared.0.share(shared.1)),
        tokio::spawn(Arc::clone(links).choose()),
        tokio::spawn(Arc::clone(links).dial_after_sleep()),
        tokio::spawn(called.0.answer_calls(called.1)),
        tokio::spawn(renews.0.renew_logins(renews.1)),
        tokio::spawn(offsite.0.keep_offsite(offsite.1)),
        tokio::spawn(files.0.keep_files(files.1)),
        tokio::spawn(usage.0.tell_usage(usage.1)),
        tokio::spawn(take_over(links.home.clone(), links.env.clone())),
    ]
    .map(Task)
}

/// Keep the lines of `router` until the task is dropped.
pub async fn keep(links: Arc<Links>, router: Arc<Router>) {
    let _all = begun(&links, &router);
    let mut renewed = links.renewed.subscribe();
    let mut stamp = None;
    let mut asked = Instant::now();
    loop {
        renewed.mark_unchanged();
        let (home, env) = (links.home.clone(), links.env.clone());
        let now = pool::blocking(move || (stamp_of(&home), mirror::stamp(&home, &env))).await;
        let again = links.has_more_to_do() && asked.elapsed() > AGAIN;
        let is_store = |was: &(_, _)| was.0 == now.0;
        if !stamp.as_ref().is_some_and(is_store) || again {
            links.read_again(&router).await;
        }
        if stamp.as_ref() != Some(&now) || again {
            stamp = Some(now);
            asked = Instant::now();
            links.settle(&router).await;
        }
        tokio::select! {
            () = tokio::time::sleep(links.pace.look) => {}
            _ = renewed.changed() => {}
        }
    }
}

/// What this machine kept by itself before there was a store in common goes into it, once. The
/// system's secure store may be shut until its owner signs in.
async fn take_over(home: Home, env: Env) {
    loop {
        let (at, of) = (home.clone(), env.clone());
        let taken = move || crate::accounts::before::take_over(&at, &of, &SystemKeychain);
        match pool::blocking(taken).await {
            Ok(()) => return,
            Err(why) => tracing::warn!(%why, "the keys of before are not in the store yet"),
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Tells whether the store, or where this machine can be dialled, is another than before.
fn stamp_of(home: &Home) -> impl PartialEq + Send + use<> {
    (store::stamp(home), super::book::addresses(home))
}

async fn ended_after(gap: Duration, line: Arc<Line>) {
    tokio::time::sleep(gap).await;
    line.end();
}

/// Ends with whoever holds it.
pub(super) struct Task(pub tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Links {
    /// Take in the store as it is on the disk now.
    pub(super) async fn read_again(self: &Arc<Self>, router: &Arc<Router>) {
        let _one = self.reading.lock().await;
        let of = Arc::clone(self);
        let read = pool::blocking(move || of.read()).await;
        self.set(read.map(Arc::new), router);
    }

    fn set(self: &Arc<Self>, read: Result<Arc<Kept>, String>, router: &Arc<Router>) {
        let (kept, fault) = match read {
            Ok(kept) => (Some(kept), None),
            Err(why) => (None, Some(why)),
        };
        if let Some(why) = &fault {
            tracing::warn!(%why, "no line to another machine");
        }
        let peers = kept
            .as_ref()
            .map_or_else(Vec::new, |kept| kept.book.peers.clone());
        let keys = peers.iter().map(|peer| peer.key().clone());
        *self.known.write().unwrap_or_else(PoisonError::into_inner) = keys.collect();
        let me = kept.as_ref().map(|kept| &*kept.store.keys.id);
        self.news.call_me(me.unwrap_or(super::HERE));
        self.keep_lines(peers, router);
        if let Some(kept) = &kept {
            self.say_version(&kept.held.head);
        }
        let mut state = self.state();
        let before = std::mem::replace(&mut state.kept, kept.clone());
        let is_other = state.fault != fault
            || before.map(|before| before.held.clone()) != kept.map(|kept| kept.held.clone());
        state.fault = fault;
        drop(state);
        self.line_moved();
        self.renewed.send_replace(());
        if is_other {
            router.control.events.emit(json!({ "kind": "machine" }));
        }
    }

    /// A line to each of `peers`, and none to anybody else.
    fn keep_lines(self: &Arc<Self>, peers: Vec<Peer>, router: &Arc<Router>) {
        let machines: Vec<String> = peers.iter().map(|peer| peer.machine.clone()).collect();
        self.news.keep(&machines);
        let mut state = self.state();
        let lines = &mut state.lines;
        lines.retain(|id, line| {
            let key = line.peer().is.line;
            let stays = peers.iter().any(|p| p.machine == *id && *p.key() == key);
            if !stays {
                // The answer to its own goodbye still goes out on it.
                tokio::spawn(ended_after(self.pace.gap, Arc::clone(line)));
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
        tokio::time::sleep(self.pace.offer).await;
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
        let (n, since) = (line.take(send.clone()), Instant::now());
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
                if since.elapsed() < AT_ONCE {
                    links.ask_if_out(&line, &router).await;
                }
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
        let links = Arc::clone(self);
        let fleet = FleetServer::new(Door {
            links: Arc::clone(self),
            router: Arc::clone(&router),
        })
        .max_decoding_message_size(MOST);
        tokio::spawn(async move {
            let _serving = line.serving();
            let answers = service_fn(move |request| {
                let (router, links, fleet) =
                    (Arc::clone(&router), Arc::clone(&links), fleet.clone());
                async move {
                    Ok::<_, std::convert::Infallible>(
                        served::answer(&router, &links, Some(fleet), request).await,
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
