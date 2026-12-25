//! Keeping a line to every machine. Each one is asked on a line of its own; whoever can dial
//! does, and a machine that was reached and does not reach back within a few seconds is offered a
//! line on which it may ask. Dead lines are found by the pings of HTTP/2.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use http::Request;
use http_body_util::{BodyExt as _, Empty};
use hyper::client::conn::http2::SendRequest;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::pki_types::ServerName;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client};

use super::book::{Book, Peer};
use super::key::{Own, Public};
use super::line::Line;
use super::tls::{self, Way};
use super::{Links, State, served};
use crate::router::server::{Body, Router};
use crate::sync::secrets::Secrets;

const PING: Duration = Duration::from_secs(15);
const PING_ANSWER: Duration = Duration::from_secs(10);
const HANDSHAKE: Duration = Duration::from_secs(8);
/// A line that lasted this long was a good one.
const STEADY: Duration = Duration::from_secs(30);
/// How often a machine is asked how it is: while somebody looks and it said that something
/// changed, and otherwise.
const LOOKED_AT: Duration = Duration::from_secs(1);
const UNSEEN: Duration = Duration::from_secs(30);
/// What may be on its way: a busy team's log must not wait for another's.
const STREAM_WINDOW: u32 = 1 << 20;
const LINE_WINDOW: u32 = 8 << 20;

/// Keep the lines of `router` until the task is dropped.
pub async fn keep(links: Arc<Links>, router: Arc<Router>) {
    let mut stamp = None;
    let mut asked = Instant::now();
    loop {
        let now = std::fs::metadata(super::book::path(&links.home))
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        // The key may be shut in until the person has signed in.
        let again = links.state().fault.is_some() && asked.elapsed() > UNSEEN;
        if now != stamp || again {
            stamp = now;
            asked = Instant::now();
            let of = Arc::clone(&links);
            let read = tokio::task::spawn_blocking(move || of.read()).await;
            match read {
                Ok(read) => links.set(read, &router),
                Err(error) => tracing::error!(%error, "the list of machines was not read"),
            }
        }
        tokio::time::sleep(Duration::from_millis(links.pace.look_ms)).await;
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
        let known = Arc::clone(&self.known);
        let own = own.and_then(|own| {
            let config = tls::dialled(&own, move |key| {
                known
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contains(key)
            });
            config.map(|c| (own, c)).map_err(|e| e.to_string())
        });
        let (own, fault) = match own {
            Ok(own) => (Some(own), None),
            Err(why) => (None, book.is_some().then_some(why)),
        };
        if let Some(why) = &fault {
            tracing::warn!(%why, "no line to another machine");
        }
        let peers: Vec<Peer> = book
            .as_ref()
            .filter(|_| own.is_some())
            .map_or_else(Vec::new, |book| book.peers.clone());
        *self.known.write().unwrap_or_else(PoisonError::into_inner) = peers
            .iter()
            .filter_map(|peer| Public::from_text(&peer.key))
            .collect();
        let mut state = self.state();
        let State { lines, .. } = &mut *state;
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
            let (links, router) = (Arc::clone(self), Arc::clone(router));
            tokio::spawn(async move {
                line.while_known(links.attend(&line, &router)).await;
            });
        }
        (state.book, state.own, state.fault) = (book, own, fault);
        drop(state);
        router.control.events.emit(json!({ "kind": "machine" }));
    }

    /// Everything about one other machine, for as long as it is known.
    async fn attend(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>) {
        let first = Duration::from_millis(self.pace.first_ms);
        let most = Duration::from_millis(self.pace.most_ms);
        let mut wait = first;
        let mut up_since: Option<Instant> = None;
        loop {
            if line.is_up() {
                up_since.get_or_insert_with(Instant::now);
            } else {
                if let Some(since) = up_since.take() {
                    if since.elapsed() > STEADY {
                        wait = first;
                    }
                    tokio::time::sleep(wait).await;
                }
                if !line.is_up() {
                    match self.dial(line, Way::Ask).await {
                        Ok(stream) => self.asking(line, router, stream).await,
                        Err(why) => line.failed(why),
                    }
                    if line.is_up() {
                        up_since = Some(Instant::now());
                    }
                }
            }
            if line.is_up() && !line.is_served() {
                tokio::time::sleep(Duration::from_millis(self.pace.offer_ms)).await;
                if line.is_up()
                    && !line.is_served()
                    && let Ok(stream) = self.dial(line, Way::Serve).await
                {
                    serving(line, router, stream);
                }
            }
            if line.is_up() && line.is_served() {
                line.moved.notified().await;
                continue;
            }
            tokio::select! {
                () = line.moved.notified() => {}
                () = tokio::time::sleep(wait) => {}
            }
            wait = if line.has_come() {
                first
            } else {
                most.min(wait * 2)
            };
        }
    }

    /// A line to it, over whichever of its addresses answers first with its key.
    async fn dial(&self, line: &Line, way: Way) -> Result<client::TlsStream<TcpStream>, String> {
        let peer = line.peer();
        if peer.addresses.is_empty() {
            return Err("it listens to itself alone, so it has to dial this machine".to_owned());
        }
        let theirs = Public::from_text(&peer.key).ok_or("its key cannot be read")?;
        let config = {
            let state = self.state();
            let (own, _) = state.own.as_ref().ok_or("this machine has no key")?;
            tls::dialling(own, theirs, way).map_err(|e| e.to_string())?
        };
        let mut tries: FuturesUnordered<_> = peer
            .addresses
            .iter()
            .map(|address| {
                let connector = TlsConnector::from(Arc::clone(&config));
                let to = (address.clone(), peer.port);
                async move {
                    let reached = tokio::time::timeout(HANDSHAKE, async {
                        let stream = TcpStream::connect(to).await?;
                        stream.set_nodelay(true)?;
                        let name =
                            ServerName::try_from("cdeck.invalid").map_err(std::io::Error::other)?;
                        connector.connect(name, stream).await
                    });
                    match reached.await {
                        Ok(Ok(stream))
                            if Way::of(stream.get_ref().1.alpn_protocol()) == Some(way) =>
                        {
                            Ok(stream)
                        }
                        Ok(Ok(_)) => Err("it speaks another version".to_owned()),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(_) => Err("no answer in time".to_owned()),
                    }
                }
            })
            .collect();
        let mut why = String::new();
        while let Some(tried) = tries.next().await {
            match tried {
                Ok(stream) => return Ok(stream),
                Err(error) => why = error,
            }
        }
        Err(why)
    }

    /// Another machine dialled this one.
    pub async fn accept(self: &Arc<Self>, stream: TcpStream, router: &Arc<Router>) {
        let config = self.state().own.as_ref().map(|(_, c)| Arc::clone(c));
        let Some(config) = config else {
            return;
        };
        let shaken = tokio::time::timeout(HANDSHAKE, TlsAcceptor::from(config).accept(stream));
        let stream = match shaken.await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::info!(%error, "a line was refused");
                return;
            }
            Err(_) => return,
        };
        let (_, session) = stream.get_ref();
        let key = session
            .peer_certificates()
            .and_then(|keys| keys.first())
            .map(|key| Public::of(key).to_text());
        let way = Way::of(session.alpn_protocol());
        let line = self
            .state()
            .lines
            .values()
            .find(|line| Some(line.peer().key) == key)
            .map(Arc::clone);
        match (line, way) {
            (Some(line), Some(Way::Ask)) => serving(&line, router, stream),
            (Some(line), Some(Way::Serve)) => self.asking(&line, router, stream).await,
            _ => {}
        }
    }

    /// Ask on `stream` from now on, and follow what changes there.
    async fn asking<S>(self: &Arc<Self>, line: &Arc<Line>, router: &Arc<Router>, stream: S)
    where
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
        let (links, line, router) = (Arc::clone(self), Arc::clone(line), Arc::clone(router));
        tokio::spawn(async move {
            let ends = async {
                tokio::select! {
                    ended = connection => {
                        if let Err(error) = ended {
                            line.failed(format!("the line broke ({error})"));
                        }
                    }
                    () = links.follow(&line, &router, n, send) => {}
                }
            };
            line.while_known(ends).await;
            if line.lose(n) {
                let id = line.peer().machine;
                router
                    .control
                    .events
                    .emit(json!({ "kind": "machine", "machine": id }));
            }
        });
    }

    /// Know how the machine is as long as line `n` is the one.
    async fn follow(&self, line: &Line, router: &Router, n: u64, mut send: SendRequest<Body>) {
        while line.is_the(n) {
            let Ok(events) = send.send_request(get("events")).await else {
                // The connection ends by itself.
                return std::future::pending().await;
            };
            let mut events = events.into_body();
            line.stale.store(true, Ordering::Relaxed);
            let mut looked: Option<Instant> = None;
            // Somebody read what it last said, perhaps before their page listens for changes.
            let mut wanted = false;
            loop {
                let is_stale = line.stale.load(Ordering::Relaxed);
                let every = if wanted || (is_stale && self.is_watched(router)) {
                    LOOKED_AT
                } else {
                    UNSEEN
                };
                let due = looked.map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
                tokio::select! {
                    frame = events.frame() => match frame {
                        Some(Ok(frame)) => if frame.data_ref().is_some_and(|d| d.starts_with(b"data:")) {
                            line.stale.store(true, Ordering::Relaxed);
                        },
                        _ => break,
                    },
                    () = tokio::time::sleep(due) => {}
                    () = line.wanted.notified() => wanted = true,
                }
                if looked.is_none_or(|at| at.elapsed() >= every) {
                    (looked, wanted) = (Some(Instant::now()), false);
                    line.stale.store(false, Ordering::Relaxed);
                    self.look(line, router, &mut send).await;
                }
                if !line.is_the(n) {
                    return;
                }
            }
            tokio::time::sleep(LOOKED_AT).await;
        }
    }

    async fn look(&self, line: &Line, router: &Router, send: &mut SendRequest<Body>) {
        let said = async {
            let answer = send.send_request(get("machine")).await.ok()?;
            if !answer.status().is_success() {
                return None;
            }
            let bytes = answer.into_body().collect().await.ok()?.to_bytes();
            serde_json::from_slice::<Value>(&bytes).ok()
        };
        if let Some(is) = said.await
            && line.heard(is)
        {
            let id = line.peer().machine;
            router
                .control
                .events
                .emit(json!({ "kind": "machine", "machine": id }));
        }
    }
}

fn get(path: &str) -> Request<Body> {
    let mut request = Request::new(
        Empty::<Bytes>::new()
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    if let Ok(uri) = format!("http://cdeck/__cdeck/api/{path}").parse() {
        *request.uri_mut() = uri;
    }
    request
}

/// Answer what the machine asks on `stream`, until one of them ends it.
fn serving<S>(line: &Arc<Line>, router: &Arc<Router>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (line, router) = (Arc::clone(line), Arc::clone(router));
    tokio::spawn(async move {
        let _serving = line.serving();
        let answers = service_fn(move |request| {
            let router = Arc::clone(&router);
            async move { Ok::<_, std::convert::Infallible>(served::answer(&router, request).await) }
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
