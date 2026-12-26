//! The router's HTTP side (Node's router/server.js and the session path of
//! handler.js): 127.0.0.1 only, `/__cdeck/healthz`, the Host check,
//! admission by token, and every other request relayed. This first cut relays
//! on the session's own login only (Node's `passthroughOnly` table); account
//! selection, retries and the ledger build on it.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use tokio::net::TcpListener;

use crate::model::roles::Role;
use crate::model::route_table::RouteTable;
use crate::model::tiers::{Tier, Tiers};
use crate::providers::body::Body as ReadBody;
use crate::providers::{Burst, Limits, ProviderId};
use crate::router::attempt::{Answer, Attempts, Logins, Selector, Upstream};
use crate::router::classify::Request as Classified;
use crate::router::headers::{self, Answered};
use crate::router::ledger::{self, Row, Usage};
use crate::router::select::{Ask, Penalties, Picker, Resolved, Snapshot};
use crate::router::sse::Tap;

pub const ANTHROPIC_BASE: &str = "https://api.anthropic.com";
const DEFAULT_BODY_CAP: usize = 67_108_864;

pub(crate) type Body = UnsyncBoxBody<Bytes, std::io::Error>;

/// The router's settings and counters, shared by every connection.
pub struct Router {
    pub token: String,
    pub body_cap: usize,
    /// Where `session` and `anthropic` targets go: the API, or a test's fake.
    pub anthropic_base: String,
    /// cdeck's home, for the ledger; `None` keeps no ledger (tests that do not look at it).
    pub home: Option<std::path::PathBuf>,
    /// The tier table: what a request's model id is routed as.
    pub tiers: Tiers,
    /// The route table, what the selector knows of the machine, and who sits out.
    pub routing: std::sync::Mutex<Routing>,
    /// The logins account targets are sent with (read only).
    pub logins: Arc<dyn Logins>,
    /// The control plane: tickets, page sessions, the ring of recent rows.
    pub control: Arc<crate::router::control::Control>,
    /// Auto mode's command check for helper replies, run on Claude.
    pub checker: Arc<crate::router::check::Checker>,
    /// The names a peer from the network may call this machine (its host name, `<host>.local`, configured ones).
    pub names: Vec<String>,
    /// Wakes the daemon's ranker: a penalty started (the files it watches wake it too).
    pub rerank: Arc<tokio::sync::Notify>,
    /// The subagents the main agents started, and the conversations tagged as theirs.
    pub attribution: Arc<crate::router::attribution::Attribution>,
    /// Runs research subagents' tasks on harness logins (`agy`); `None` where there is none.
    pub harness: Option<Arc<crate::router::harness::Host>>,
    /// The sessions that run here; `None` where there are none (tests of the router alone).
    pub sessions: Option<Arc<crate::router::sessions::Sessions>>,
    /// The other machines; `None` where there are none to be had (tests of the router alone).
    pub links: Option<Arc<crate::link::Links>>,
    pub(crate) client: reqwest::Client,
    started: Instant,
    port: AtomicU64,
    served: AtomicU64,
    last_served_at: AtomicU64,
}

/// How long a provider may send nothing, unless the route table says otherwise.
const SILENCE: Duration = Duration::from_mins(10);

fn client(silence: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .pool_idle_timeout(Duration::from_secs(120))
        .read_timeout(silence)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        // Local models need no certificates, and every other call then says what is missing.
        .or_else(|error| {
            tracing::error!(%error, "no provider can be reached from this system");
            crate::harness::to_the_daemon().build()
        })
        .unwrap_or_default()
}

impl Router {
    #[must_use]
    pub fn new(token: String, anthropic_base: &str) -> Self {
        let client = client(SILENCE);
        Self {
            token,
            body_cap: DEFAULT_BODY_CAP,
            anthropic_base: anthropic_base.trim_end_matches('/').to_owned(),
            home: None,
            tiers: Tiers::built_in(),
            routing: std::sync::Mutex::new(Routing::default()),
            logins: Arc::new(NoLogins),
            control: Arc::new(crate::router::control::Control::default()),
            checker: Arc::new(crate::router::check::Checker::new(
                client.clone(),
                anthropic_base,
            )),
            names: Vec::new(),
            rerank: Arc::new(tokio::sync::Notify::new()),
            attribution: Arc::default(),
            harness: None,
            sessions: None,
            links: None,
            client,
            started: Instant::now(),
            port: AtomicU64::new(0),
            served: AtomicU64::new(0),
            last_served_at: AtomicU64::new(0),
        }
    }

    /// How long a provider may send nothing. A reply that goes on arriving has no limit: a model may
    /// think for longer than any that would end a dead line in time.
    pub fn allow_silence(&mut self, silence: Duration) {
        self.client = client(silence);
    }

    fn port(&self) -> u16 {
        u16::try_from(self.port.load(Ordering::Relaxed)).unwrap_or(0)
    }
}

/// Serve on a bound listener until the task is dropped.
pub async fn serve(listener: TcpListener, router: Arc<Router>) -> std::io::Result<()> {
    router
        .port
        .store(u64::from(listener.local_addr()?.port()), Ordering::Relaxed);
    loop {
        let (stream, peer) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        tokio::spawn(greet(stream, Arc::clone(&router), peer));
    }
}

/// How long a connection may take to say what it wants.
const HEAD_TIMEOUT: Duration = Duration::from_secs(70);

/// Another machine's line starts with a TLS handshake; everything else is plain HTTP.
async fn greet(stream: tokio::net::TcpStream, router: Arc<Router>, peer: SocketAddr) {
    const HANDSHAKE: u8 = 0x16;
    if let Some(links) = &router.links {
        let mut first = [0];
        match tokio::time::timeout(HEAD_TIMEOUT, stream.peek(&mut first)).await {
            Ok(Ok(1)) if first == [HANDSHAKE] => return links.accept(stream, &router).await,
            Ok(Ok(1)) => {}
            _ => return,
        }
    }
    converse(stream, router, Peer::Address(peer)).await;
}

/// Who is at the other end of a connection.
#[derive(Debug, Clone, Copy)]
enum Peer {
    Address(SocketAddr),
    /// Whoever was given the daemon's socket: workers in containers, and nobody else is served.
    #[cfg_attr(not(unix), expect(dead_code, reason = "no such socket there"))]
    Socket,
}

async fn converse<S>(stream: S, router: Arc<Router>, peer: Peer)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let service = service_fn(move |request| {
        let router = Arc::clone(&router);
        async move { Ok::<_, Infallible>(handle(&router, request, peer).await) }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEAD_TIMEOUT)
        .keep_alive(true)
        .serve_connection(TokioIo::new(stream), service);
    if let Err(error) = connection.await {
        tracing::debug!(%error, "connection ended");
    }
}

/// Serve the workers of this machine's containers on a socket, until the task is dropped.
#[cfg(unix)]
pub async fn serve_workers(socket: &std::path::Path, router: Arc<Router>) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    if let Some(folder) = socket.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    // What a daemon before this one left; its port is ours by now.
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(converse(stream, Arc::clone(&router), Peer::Socket));
    }
}

/// Where the daemon listens (`CDECK_LISTEN` in ~/.cdeck/settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listen {
    /// Every IPv4 interface, so the LAN and a VPN (Tailscale) reach it: the default.
    All,
    /// 127.0.0.1 only.
    Local,
}

impl Listen {
    /// `local` (or `loopback`) keeps the daemon on this machine; anything else is every interface.
    #[must_use]
    pub fn from_setting(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("local" | "loopback") => Self::Local,
            _ => Self::All,
        }
    }
}

/// How long whoever has a port already may take to answer on it.
const TAKEN: std::time::Duration = std::time::Duration::from_millis(300);

/// Bind as `listen` says (port 0 for an ephemeral one). macOS gives out a port on this machine's
/// own address while another program has it on every address, and the first gets no call from here
/// any more; so a port that somebody answers on is in use.
pub async fn bind(port: u16, listen: Listen) -> std::io::Result<TcpListener> {
    let here = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port)));
    if port != 0 && matches!(tokio::time::timeout(TAKEN, here).await, Ok(Ok(_))) {
        return Err(std::io::ErrorKind::AddrInUse.into());
    }
    let ip = match listen {
        Listen::All => [0, 0, 0, 0],
        Listen::Local => [127, 0, 0, 1],
    };
    TcpListener::bind(SocketAddr::from((ip, port))).await
}

fn full(body: impl Into<Bytes>) -> Body {
    Full::new(body.into())
        .map_err(|never| match never {})
        .boxed_unsync()
}

/// The router's own error envelope (hold.js): compact JSON, `content-type` only.
fn fail(status: StatusCode, kind: &str, message: &str) -> Response<Body> {
    let body =
        json!({ "type": "error", "error": { "type": kind, "message": message } }).to_string();
    let mut response = Response::new(full(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

/// Largest API body the daemon reads (Node's control.js `readJson` cap).
const API_BODY_CAP: usize = 1_048_576;

/// What a call of the API answers, as a response.
pub(crate) fn said(reply: crate::model::api::Reply) -> Response<Body> {
    match reply {
        Ok(value) => crate::router::control::send(StatusCode::OK, &value),
        Err(error) => crate::router::control::send(
            StatusCode::from_u16(error.kind.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &error.to_value(),
        ),
    }
}

/// The JSON a call carries (`Null` for none), or the response that refuses it.
pub(crate) async fn json_body(
    request: Request<Incoming>,
) -> Result<serde_json::Value, Response<Body>> {
    let refuse =
        |status, why: String| crate::router::control::send(status, &json!({ "error": why }));
    let bytes = Limited::new(request.into_body(), API_BODY_CAP)
        .collect()
        .await
        .map_err(|_| {
            refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                "that is more than the daemon accepts in one call".to_owned(),
            )
        })?
        .to_bytes();
    if bytes.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        refuse(
            StatusCode::BAD_REQUEST,
            format!("the body is not JSON: {error}"),
        )
    })
}

/// An admitted call that may be for another machine.
async fn beyond(router: &Arc<Router>, request: Request<Incoming>, path: &str) -> Response<Body> {
    if let Some(links) = &router.links {
        let rest = path.strip_prefix("/__cdeck/api/").unwrap_or_default();
        if rest == "machines" && request.method() == http::Method::GET {
            return said(Ok(links.machines(router).await));
        }
        if rest == "start" && request.method() == http::Method::POST {
            return match json_body(request).await {
                Ok(open) => said(links.start(router, open).await),
                Err(refused) => refused,
            };
        }
        if let Some((machine, rest)) = rest.strip_prefix("at/").and_then(|r| r.split_once('/')) {
            let machine = crate::model::js::decode_uri_component(machine);
            return links.pass(router, &machine, rest, request).await;
        }
    }
    api(router, request, path).await
}

/// One admitted call of the API: `events` is the change feed as server-sent
/// events; anything else goes to the app's areas, off the async runtime.
pub(crate) async fn api(router: &Router, request: Request<Incoming>, path: &str) -> Response<Body> {
    let rest = path.trim_start_matches("/__cdeck/api/").to_owned();
    if rest == "events" && request.method() == http::Method::GET {
        return events(router);
    }
    let Some(app) = router.control.app().cloned() else {
        return crate::router::control::send(
            StatusCode::NOT_FOUND,
            &json!({ "error": "no such endpoint" }),
        );
    };
    let method = request.method().as_str().to_owned();
    let query = request
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let body = match json_body(request).await {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let mut call = crate::model::api::Call::new(&method, &rest, body);
    call.query = query;
    let control = Arc::clone(&router.control);
    let answered = tokio::task::spawn_blocking(move || {
        let emit = |event: serde_json::Value| control.events.emit(event);
        app.call(&call, &emit)
    })
    .await;
    match answered {
        Ok(Some(reply)) => said(reply),
        Ok(None) => crate::router::control::send(
            StatusCode::NOT_FOUND,
            &json!({ "error": "no such endpoint" }),
        ),
        Err(_) => crate::router::control::send(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({ "error": "the call failed inside the daemon" }),
        ),
    }
}

/// `api/events`: every announced change as one `data:` line.
fn events(router: &Router) -> Response<Body> {
    feed(tokio_stream_of(router.control.events.subscribe()))
}

/// `changes` as server-sent events, with a comment every 15 s so that proxies and the client see
/// that the stream is alive.
pub(crate) fn feed(changes: impl Stream<Item = Bytes> + Send + 'static) -> Response<Body> {
    let changes = Box::pin(changes);
    let beats = futures_util::stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_secs(15)).await;
        Some((Bytes::from_static(b": alive\n\n"), ()))
    });
    let lines = futures_util::stream::select(changes, beats)
        .map(|chunk| Ok::<_, std::io::Error>(Frame::data(chunk)));
    let mut response = Response::new(BodyExt::boxed_unsync(StreamBody::new(
        Box::pin(futures_util::stream::once(async {
            Ok::<_, std::io::Error>(Frame::data(Bytes::from_static(b": ready\n\n")))
        }))
        .chain(lines),
    )));
    let headers = response.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        http::header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-store"),
    );
    response
}

/// The feed's events as SSE chunks; a lagging follower skips ahead, a closed feed ends the stream.
fn tokio_stream_of(
    receiver: tokio::sync::broadcast::Receiver<serde_json::Value>,
) -> impl Stream<Item = Bytes> + Send {
    futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => return Some((Bytes::from(format!("data: {event}\n\n")), receiver)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

/// One request to the control plane: from a page, the command line or a session's `worker`.
async fn control(
    router: &Arc<Router>,
    request: Request<Incoming>,
    path: &str,
    worker: Option<crate::session::ids::SessionId>,
    is_front: bool,
) -> Response<Body> {
    let about_sessions = router.sessions.as_ref().and_then(|sessions| {
        Some((
            sessions,
            crate::router::sessions::http::Asked::of(request.method(), path)?,
        ))
    });
    if let Some((sessions, asked)) = &about_sessions
        && let Some(own) = asked.worker_of()
    {
        if worker.as_ref() != Some(own) {
            return crate::router::control::send(
                StatusCode::UNAUTHORIZED,
                &json!({ "error": "only that session's worker may ask this" }),
            );
        }
        return crate::router::sessions::http::answer(sessions, asked.clone(), request).await;
    }
    let own = crate::router::control::OWN_API
        .iter()
        .any(|p| path.strip_prefix("/__cdeck") == Some(p));
    let to_app = path.starts_with("/__cdeck/api/") && !own;
    // Answered here, or admitted to the app; nothing borrowed from the request outlives this block.
    let (admitted, origin) = {
        let state = || state_of(router);
        let asked = crate::router::control::Asked {
            method: request.method(),
            path,
            query: request.uri().query(),
            headers: request.headers(),
        };
        let context = crate::router::control::Context {
            token: &router.token,
            port: router.port(),
            host: request
                .headers()
                .get(http::header::HOST)
                .and_then(|h| h.to_str().ok())
                .unwrap_or("127.0.0.1"),
            is_front,
            now_ms: crate::model::time::now_ms().unsigned_abs(),
            state: &state,
        };
        let is_code = path == "/__cdeck/app/enter" && request.method() == http::Method::POST;
        let admitted = if to_app {
            router.control.admit(&asked, &context).map(Some)
        } else if is_code {
            Ok(None)
        } else {
            Err(router.control.handle(&asked, &context))
        };
        (admitted, context.origin())
    };
    let who = match admitted {
        Ok(Some(who)) => who,
        Ok(None) => {
            return crate::phone::enter(&router.control.devices, request, &origin).await;
        }
        Err(response) => return response,
    };
    if let Some(rest) = path.strip_prefix("/__cdeck/api/devices")
        && let Some(rest) = rest
            .strip_prefix('/')
            .or(Some(rest).filter(|r| r.is_empty()))
    {
        return crate::phone::answer(router, &who, request, rest, is_front).await;
    }
    if let Some((sessions, asked)) = about_sessions {
        return crate::router::sessions::http::answer(sessions, asked, request).await;
    }
    return beyond(router, request, path).await;
}

/// One request. A loopback peer is this machine and is treated as before; a peer
/// from the network (LAN, VPN) must name this machine by an IP address or one of
/// its own names (so a rebinding page cannot reach it), and its data-plane
/// requests must carry the router token (never relayed on its own login).
async fn handle(
    router: &Arc<Router>,
    mut request: Request<Incoming>,
    peer: Peer,
) -> Response<Body> {
    crate::former::request(&mut request);
    let path = request.uri().path().to_owned();
    if path == "/__cdeck/healthz" {
        return healthz(router);
    }
    let from = match peer {
        Peer::Address(peer) => Some(peer.ip().is_loopback()),
        Peer::Socket => None,
    };
    let host = request.headers().get(http::header::HOST);
    // Through the address with `https`: a proxy on this machine or another passes it on, so the
    // peer says nothing about who asks. It leads to the page and to nothing else.
    let is_front = host
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| router.control.devices.is_front(host));
    let local = from == Some(true);
    let named = match from {
        _ if is_front => path.starts_with("/__cdeck/app") || path.starts_with("/__cdeck/api/"),
        Some(true) => loopback_host(host, router.port()),
        Some(false) => network_host(host, router.port(), &router.names),
        None => false,
    };
    // The worker of a session, by its ticket. A page that rebinds a name has none, so a worker in
    // a container may call this machine what it is called there.
    let worker = router.sessions.as_ref().and_then(|sessions| {
        sessions.holder(crate::router::sessions::http::ticket_of(request.headers())?)
    });
    if !named && worker.is_none() {
        return fail(
            StatusCode::FORBIDDEN,
            "permission_error",
            "this router answers to its loopback address, an IP address or this machine's own name",
        );
    }
    // The control plane is not counted as served (Node counts the data plane only).
    if path.starts_with("/__cdeck/") {
        return control(router, request, &path, worker, is_front).await;
    }
    if worker.is_some() && path != "/v1/messages" {
        return fail(
            StatusCode::NOT_FOUND,
            "not_found_error",
            "a session's worker can only ask a model",
        );
    }
    router.served.fetch_add(1, Ordering::Relaxed);
    router.last_served_at.store(
        crate::model::time::now_ms().unsigned_abs(),
        Ordering::Relaxed,
    );
    // On this machine a missing or wrong token is not refused: the request goes
    // on the session's own login only (Node's passthroughOnly). From the network
    // it is refused, so the daemon is never an open relay.
    let admitted = worker.is_some() || admitted(router, request.headers());
    if !local && !admitted {
        return fail(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "a request from another machine needs this router's token in x-cdeck-token",
        );
    }
    relay(router, request, admitted, worker.is_some()).await
}

fn healthz(router: &Router) -> Response<Body> {
    let last = router.last_served_at.load(Ordering::Relaxed);
    let body = json!({
        "ok": true,
        "port": router.port(),
        "pid": std::process::id(),
        "uptimeMs": u64::try_from(router.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "served": router.served.load(Ordering::Relaxed),
        "lastServedAt": if last == 0 { serde_json::Value::Null } else { last.into() },
    });
    let mut response = Response::new(full(body.to_string()));
    let headers = response.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        http::header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-store"),
    );
    response
}

/// Node's Host check: a loopback name, and no port or the router's own.
/// A `Host` header's name and port (the port empty when not given).
fn split_host(host: &str) -> (&str, &str) {
    let (name, given) = if host.ends_with(']') {
        (host, "")
    } else {
        host.rsplit_once(':').map_or((host, ""), |(n, p)| (n, p))
    };
    let name = if name == "::1" && !given.is_empty() && !host.starts_with('[') {
        host
    } else {
        name
    };
    (name, given)
}

fn loopback_host(host: Option<&http::HeaderValue>, port: u16) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let (name, given) = split_host(host);
    ["127.0.0.1", "localhost", "[::1]", "::1"].contains(&name)
        && (given.is_empty() || given == port.to_string())
}

/// From the network: an IP literal (a rebinding page can only use a domain
/// name), or one of this machine's own names.
fn network_host(host: Option<&http::HeaderValue>, port: u16, names: &[String]) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let (name, given) = split_host(host);
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    let ours = bare.parse::<std::net::IpAddr>().is_ok()
        || names.iter().any(|n| n.eq_ignore_ascii_case(bare));
    ours && (given.is_empty() || given == port.to_string())
}

/// The token compared in constant time (its length is not secret).
fn admitted(router: &Router, headers: &http::HeaderMap) -> bool {
    let given = headers
        .get("x-cdeck-token")
        .and_then(|v| v.to_str().ok())
        .map_or("", str::trim);
    let want = router.token.as_bytes();
    let given = given.as_bytes();
    given.len() == want.len()
        && given
            .iter()
            .zip(want)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// The selector's state: the table, the machine as last seen, the penalties.
#[derive(Default)]
pub struct Routing {
    pub table: RouteTable,
    pub snapshot: Snapshot,
    pub penalties: Penalties,
    /// Where each conversation's prompt cache lives.
    pub affinity: crate::router::affinity::Affinity,
}

/// No logins: account targets are skipped (a router run without a home).
struct NoLogins;

impl Logins for NoLogins {
    fn token(&self, profile: &str) -> Result<String, String> {
        Err(format!(
            "{profile}: no logins are configured for this router"
        ))
    }

    fn refuse(&self, _token: &str) {}

    fn renewing(&self) -> bool {
        false
    }
}

/// The selector for one request: the whole table when admitted, the session's
/// own login only when not (Node's passthroughOnly), and always for a command check.
struct Choosing<'a> {
    routing: &'a std::sync::Mutex<Routing>,
    rerank: &'a tokio::sync::Notify,
    own_login_only: bool,
    /// The conversation, and where its cache was (looked up once, before the first pick, as Node does).
    conversation: String,
    prefer: Option<String>,
    /// Somebody waits for this answer and goes on without it.
    waited_for: bool,
}

/// The owner's own servers after everyone else: how fast one answers is not known, and a plan
/// takes a small question in seconds. One that the session was started on keeps its place.
fn own_servers_last(targets: &mut [Resolved], ask: &Ask<'_>) {
    targets.sort_by_key(|target| {
        let is_server = matches!(
            target,
            Resolved::Account {
                provider: ProviderId::Local,
                ..
            }
        );
        is_server && target.owner() != ask.session_profile
    });
}

impl Choosing<'_> {
    /// The first moment from now to `until_ms` at which this request may have a target: a sit-out
    /// ending that gives it one, or the ranking's next event (a window's reset). A sit-out that
    /// ends without helping this request is no reason to wait.
    fn back_at(&self, ask: &Ask<'_>, now_ms: u64, until_ms: u64) -> Option<u64> {
        let routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ends: Vec<u64> = routing
            .penalties
            .sitting_out(now_ms)
            .into_iter()
            .map(|(_, _, until, _)| until)
            .filter(|at| at + HOLD_PAST_MS <= until_ms)
            .collect();
        ends.sort_unstable();
        let freed = ends.into_iter().find(|at| {
            let mut penalties = routing.penalties.clone();
            let mut picker = Picker {
                table: &routing.table,
                snapshot: &routing.snapshot,
                penalties: &mut penalties,
                now_ms: *at,
            };
            !picker.choose(ask, &[], None).is_empty()
        });
        let event = routing
            .snapshot
            .next_event_ms
            .filter(|at| *at > now_ms && at + HOLD_PAST_MS <= until_ms);
        freed.into_iter().chain(event).min()
    }
}

impl Choosing<'_> {
    /// See [`Picker::plan_for_native`]; `is_left`: whoever else there is has refused.
    fn plan_for_native(&self, ask: &Ask<'_>, is_left: bool) -> Option<String> {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Routing {
            table,
            snapshot,
            penalties,
            ..
        } = &mut *routing;
        let mut picker = Picker {
            table,
            snapshot,
            penalties,
            now_ms: crate::model::time::now_ms().unsigned_abs(),
        };
        ask.native
            .then(|| picker.plan_for_native(ask, is_left, self.prefer.as_deref()))
            .flatten()
    }
}

/// The answer to our own harness when a plan has to serve it that only its maker's program may
/// use: whose it is. The harness asks that program.
fn ask_the_program(plan: &str) -> Response<Body> {
    let message = format!("{plan} is used through its maker's own program");
    let mut response = fail(StatusCode::MISDIRECTED_REQUEST, "api_error", &message);
    if let Ok(plan) = http::HeaderValue::from_str(plan) {
        response.headers_mut().insert("x-cdeck-program", plan);
    }
    response
}

impl Selector for Choosing<'_> {
    fn choose(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.own_login_only {
            let session = Resolved::Session {
                name: "session".into(),
            };
            return if excluded.iter().any(|e| e == "session") {
                Vec::new()
            } else {
                vec![session]
            };
        }
        let Routing {
            table,
            snapshot,
            penalties,
            ..
        } = &mut *routing;
        let mut picker = Picker {
            table,
            snapshot,
            penalties,
            now_ms: crate::model::time::now_ms().unsigned_abs(),
        };
        let mut targets = picker.choose(ask, excluded, self.prefer.as_deref());
        if self.waited_for {
            own_servers_last(&mut targets, ask);
        }
        targets
    }

    fn penalise(&mut self, key: &str, for_ms: Option<u64>, why: &str, tiers: &[Tier]) {
        let mut routing = self
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = crate::model::time::now_ms().unsigned_abs();
        if tiers.is_empty() {
            routing
                .penalties
                .penalise(key, for_ms, why, now, None, None);
        }
        for tier in tiers {
            routing
                .penalties
                .penalise(key, for_ms, why, now, Some(*tier), None);
        }
        routing.affinity.release(&self.conversation);
        drop(routing);
        self.rerank.notify_one();
    }
}

/// The live ranking as `api/events` carries it (`kind: ranking`) and `api/state` shows it:
/// per tier the accounts best first with their deadlines, every account's windows, who
/// sits out until when, and the next moment the choice changes by time alone.
#[must_use]
pub fn ranking(routing: &Routing, now_ms: u64) -> serde_json::Value {
    let sitting_out: Vec<serde_json::Value> = routing
        .penalties
        .sitting_out(now_ms)
        .into_iter()
        .map(|(name, tier, until, why)| json!({ "name": name, "tier": tier.map(Tier::as_str), "until": until, "why": why }))
        .collect();
    let next = [
        routing.snapshot.next_event_ms,
        routing.penalties.next_end(now_ms),
    ]
    .into_iter()
    .flatten()
    .min();
    json!({
        "at": now_ms,
        "tiers": routing.snapshot.standing.get("tiers"),
        "accounts": with_sit_outs(routing, now_ms),
        "sittingOut": sitting_out,
        "nextEvent": next,
    })
}

/// The accounts of the standing with a refusal's or an outage's sit-out in `locked` where
/// nothing else keeps the account out (a hand lock, a login problem, a quarantine come first).
fn with_sit_outs(routing: &Routing, now_ms: u64) -> serde_json::Value {
    let mut accounts = routing
        .snapshot
        .standing
        .get("accounts")
        .cloned()
        .unwrap_or_default();
    let sitting = routing.penalties.sitting_out(now_ms);
    for row in accounts.as_array_mut().into_iter().flatten() {
        if !row.get("locked").is_some_and(serde_json::Value::is_null) {
            continue;
        }
        let name = row.get("name").and_then(serde_json::Value::as_str);
        // Several can hold at once: the one that ends last is what the account waits for.
        let out = sitting
            .iter()
            .filter(|(who, tier, ..)| tier.is_none() && Some(who.as_str()) == name)
            .max_by_key(|(_, _, until, _)| *until);
        if let Some((_, _, until, why)) = out {
            row["locked"] = crate::router::locks::view(
                None,
                crate::router::locks::Facts::default(),
                Some(crate::router::locks::SitOut {
                    until_ms: *until,
                    why,
                }),
                crate::model::time::js(i64::try_from(now_ms).unwrap_or(i64::MAX)),
            );
        }
    }
    accounts
}

/// `/__cdeck/api/state` (Node's control.js `state`): the router, the table, the
/// accounts as the snapshot sees them, who sits out, and a summary of recent rows.
fn state_of(router: &Router) -> serde_json::Value {
    let routing = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let live = ranking(&routing, crate::model::time::now_ms().unsigned_abs());
    let table = routing.table.to_value();
    let accounts: Vec<serde_json::Value> = routing
        .snapshot
        .accounts
        .iter()
        .map(|a| json!({ "name": a.name, "label": a.name, "state": if a.eligible.is_empty() { "full" } else { "ok" }, "usage": serde_json::Value::Null }))
        .collect();
    let sitting_out: Vec<serde_json::Value> = routing
        .penalties
        .sitting_out(crate::model::time::now_ms().unsigned_abs())
        .into_iter()
        .map(|(name, tier, until, why)| json!({ "name": name, "tier": tier.map(Tier::as_str), "until": until, "why": why }))
        .collect();
    let recent = router
        .control
        .recent
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut by_target = serde_json::Map::new();
    let mut by_tier = serde_json::Map::new();
    let mut tokens = 0u64;
    for row in recent.iter() {
        let target = row
            .get("via")
            .and_then(serde_json::Value::as_str)
            .or_else(|| row.get("target").and_then(serde_json::Value::as_str))
            .unwrap_or("(none)")
            .to_owned();
        let tier = row
            .get("tier")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        for (map, key) in [(&mut by_target, target), (&mut by_tier, tier)] {
            let count = map
                .get(&key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                + 1;
            map.insert(key, count.into());
        }
        tokens += row
            .pointer("/usage/input")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            + row
                .pointer("/usage/output")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
    }
    json!({
        "router": { "port": router.port(), "mode": table.get("anthropic"), "enabled": table.get("enabled"), "pid": std::process::id() },
        "config": { "path": "router.json", "exists": true, "warnings": [] },
        "tiers": Tier::ALL.map(Tier::as_str),
        "targets": table.get("targets"),
        "routes": table.get("routes"),
        "accounts": accounts,
        "sittingOut": sitting_out,
        "ranking": live,
        "summary": { "requests": recent.len(), "tokens": tokens, "byTarget": by_target, "byTier": by_tier },
    })
}

/// Who answered, as the ledger and `x-cdeck-target` name it (Node's `whoAnswered`).
fn via_of(target: &Resolved) -> String {
    match target {
        Resolved::Session { .. } => ledger::OWN_LOGIN.into(),
        Resolved::Harness { login, .. } => login.clone(),
        Resolved::Account {
            provider: ProviderId::Local,
            name,
            ..
        } => name.clone(),
        Resolved::Account {
            provider, profile, ..
        } => profile
            .clone()
            .unwrap_or_else(|| provider.as_str().to_owned()),
    }
}

fn table_name(target: &Resolved) -> &str {
    match target {
        Resolved::Session { name }
        | Resolved::Account { name, .. }
        | Resolved::Harness { name, .. } => name,
    }
}

/// What the model that answers can take: a session of our own fills its window by it.
fn limits_of(router: &Router, target: &Resolved, asked: &str) -> Limits {
    let Resolved::Account {
        name,
        provider,
        profile,
        model,
        ..
    } = target
    else {
        return Limits::default();
    };
    let wanted = model.as_deref().unwrap_or(asked);
    let Ok(model) = router.logins.model(*provider, wanted) else {
        return Limits::default();
    };
    let account = profile.as_ref().unwrap_or(name);
    router.logins.limits(*provider, account, &model)
}

/// Whoever takes the request, or nobody; or the plan whose program our own harness has to ask.
async fn answered(
    router: &Router,
    attempts: &Attempts<'_>,
    selector: &mut Choosing<'_>,
    ask: &Ask<'_>,
    hold: &Hold,
) -> Result<Answer, String> {
    // Before a plan's program is asked: an account that has room now may be one nobody knew of.
    let mut looked = selector.choose(ask, &[]).is_empty();
    if looked {
        look_again(router).await;
    }
    if let Some(plan) = selector.plan_for_native(ask, false) {
        return Err(plan);
    }
    loop {
        let answer = attempts.run(selector, ask).await;
        if matches!(answer, Answer::Commit { .. }) {
            return Ok(answer);
        }
        if !looked {
            looked = true;
            if look_again(router).await {
                continue;
            }
        }
        // A plan with room now is better than a wait for somebody else.
        if let Some(plan) = selector.plan_for_native(ask, true) {
            return Err(plan);
        }
        if !hold.until_a_target(selector, ask).await {
            return Ok(answer);
        }
    }
}

/// Take in what the machine holds that the last look did not know (see [`Logins::look_again`]).
async fn look_again(router: &Router) -> bool {
    let logins = Arc::clone(&router.logins);
    let found = tokio::task::spawn_blocking(move || logins.look_again()).await;
    let Ok(Some(snapshot)) = found else {
        return false;
    };
    router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot = snapshot;
    router.rerank.notify_one();
    true
}

/// Relay a model request. `native`: it comes from our own harness, which has no login of its own.
async fn relay(
    router: &Router,
    request: Request<Incoming>,
    admitted: bool,
    native: bool,
) -> Response<Body> {
    let started_at = crate::model::time::now_ms().unsigned_abs();
    let clock = Instant::now();
    let (parts, body) = request.into_parts();
    let Ok(collected) = Limited::new(body, router.body_cap).collect().await else {
        let message = format!("the request body is larger than {} bytes", router.body_cap);
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            &message,
        );
    };
    let body = collected.to_bytes();
    // A body that is not JSON is forwarded as it came and classified as nothing.
    // Read once and shared: selection, the drivers, the command check and the ledger ask this one
    // (the check's stream holds a handle on its tree, not a copy).
    let parsed: Option<Arc<ReadBody>> = ReadBody::read(body.clone()).map(Arc::new);
    let mut request = Classified::read(parsed.as_deref(), &parts.headers, &router.tiers);
    request.native = native;
    // Its text may speak of Claude Code's check; only Claude Code sends one.
    request.command_check &= !native;
    let subagent = subagent_of(router, parsed.as_deref(), &request);
    let ask = ask_of(
        &request,
        body.len(),
        subagent.as_ref().map(|(_, role)| *role),
        parsed.as_deref(),
    );
    let conversation = request.conversation_key();
    let prefer = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .affinity
        .get(&conversation, crate::model::time::now_ms().unsigned_abs());
    let is_side = request.why.as_deref() == Some(crate::native::opinion::claims::WHY);
    let mut selector = Choosing {
        rerank: &router.rerank,
        routing: &router.routing,
        own_login_only: !admitted || request.command_check,
        conversation: conversation.clone(),
        prefer,
        waited_for: is_side,
    };
    let burst = burst_of(router);
    let attempts = Attempts {
        client: &router.client,
        anthropic_base: &router.anthropic_base,
        logins: router.logins.as_ref(),
        burst,
        method: parts.method.clone(),
        // The query string goes on too (Node drops it, port spec 9.1; Claude Code sends `?beta=true`).
        path_and_query: parts.uri.path_and_query().map_or("/", |pq| pq.as_str()),
        incoming: &parts.headers,
        body: &body,
        parsed: parsed.as_deref(),
        request: &request,
        harness: router.harness.as_deref(),
    };
    let hold = Hold::of(router, started_at, !is_side);
    let answer = match answered(router, &attempts, &mut selector, &ask, &hold).await {
        Ok(answer) => answer,
        Err(plan) => return ask_the_program(&plan),
    };
    let (upstream, target, attempt) = match answer {
        Answer::Commit {
            upstream,
            target,
            attempt,
        } => (*upstream, target, attempt),
        Answer::Exhausted { refusals } => {
            let (why, message) = nothing_to_give(router, request.tier, &refusals);
            router.record(&Row {
                at: started_at,
                status: 503,
                ms: elapsed_ms(clock),
                error: Some(why),
                attempts: 1,
                ..request_row(&request, subagent.as_ref())
            });
            let mut reply = fail(StatusCode::SERVICE_UNAVAILABLE, "api_error", &message);
            if refusals.is_empty() {
                tell_when(&selector, &ask, &mut reply);
            }
            return reply;
        }
    };
    commit(
        router,
        upstream,
        Committing {
            target: &target,
            attempt,
            request: &request,
            subagent: subagent.as_ref(),
            login: &parts.headers,
            parsed: parsed.as_ref(),
            started_at,
            clock,
        },
    )
    .await
}

/// Waiting for a target instead of failing a request. A client retries an error for a few
/// minutes and then ends its turn, so a sit-out that ends within the ceiling is waited out here,
/// to the moment it ends. What will not end in time is said at once: a silent wait that is going
/// to fail looks like a hung session.
struct Hold {
    /// The last moment to wait to (wall-clock ms); the request's arrival when holding is off.
    until_ms: u64,
    poll_ms: u64,
}

/// Past a timed event by this much, so it has happened.
const HOLD_PAST_MS: u64 = 50;
/// How long the ranker is given to re-rank after an event, and how often it is looked at then.
const HOLD_SETTLE_MS: u64 = 3_000;
const HOLD_SETTLE_POLL_MS: u64 = 250;
/// Nobody is told to come again before this, nor for what is further off than the longest window.
const AGAIN_AFTER_MS: u64 = 60_000;
const AGAIN_WITHIN_MS: u64 = 7 * 86_400_000;

impl Hold {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // the table's bounds are small and positive
    fn of(router: &Router, arrived_ms: u64, may_wait: bool) -> Self {
        let routing = router
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let table = &routing.table;
        let ceiling = if may_wait && table.hold_enabled {
            table.hold_ceiling_ms as u64
        } else {
            0
        };
        Self {
            until_ms: arrived_ms + ceiling,
            poll_ms: (table.hold_poll_ms as u64).max(HOLD_SETTLE_POLL_MS),
        }
    }

    /// Wait until some target can take the request. `false` at once when one could already (the
    /// chain was tried and failed, which waiting does not mend) or none will be back in time.
    async fn until_a_target(&self, selector: &mut Choosing<'_>, ask: &Ask<'_>) -> bool {
        let clock = || crate::model::time::now_ms().unsigned_abs();
        if !selector.choose(ask, &[]).is_empty() {
            return false;
        }
        let started = clock();
        let Some(mut back) = selector.back_at(ask, started, self.until_ms) else {
            return false;
        };
        tracing::info!(
            tier = %ask.tier,
            back_ms = back - started,
            "holding a request"
        );
        loop {
            let now = clock();
            let wait = if now < back {
                (back - now + HOLD_PAST_MS).min(self.poll_ms)
            } else {
                HOLD_SETTLE_POLL_MS
            };
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let now = clock();
            // Whatever frees a target ends the wait: the event, a login renewed, a lock lifted.
            if !selector.choose(ask, &[]).is_empty() {
                tracing::info!(
                    tier = %ask.tier,
                    held_ms = now.saturating_sub(started),
                    "a target is back"
                );
                return true;
            }
            if now > back + HOLD_SETTLE_MS {
                match selector.back_at(ask, now, self.until_ms) {
                    Some(next) => back = next,
                    None => return false,
                }
            }
        }
    }
}

/// The answer that nobody has room says when somebody may have it, for whoever would come again.
fn tell_when(selector: &Choosing<'_>, ask: &Ask<'_>, reply: &mut Response<Body>) {
    let now = crate::model::time::now_ms().unsigned_abs();
    if let Some(back) = selector.back_at(ask, now, now + AGAIN_WITHIN_MS) {
        let at = back.max(now + AGAIN_AFTER_MS);
        reply
            .headers_mut()
            .insert("x-cdeck-again", http::HeaderValue::from(at));
    }
}

/// Why no target took the request, for the ledger, and as the client is told it: who sits out,
/// for how long and why.
fn nothing_to_give(router: &Router, tier: Tier, refusals: &[String]) -> (String, String) {
    if !refusals.is_empty() {
        let why = refusals.join("; ");
        let message = format!("every target for {tier} refused this request ({why})");
        return (why, message);
    }
    let now = crate::model::time::now_ms().unsigned_abs();
    let mut out: Vec<(u64, String)> = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .penalties
        .sitting_out(now)
        .into_iter()
        .filter(|(_, scope, ..)| scope.is_none_or(|t| t == tier))
        .map(|(name, _, until, why)| {
            let minutes = until.saturating_sub(now).div_ceil(60_000);
            (until, format!("{name} sits out for {minutes} min: {why}"))
        })
        .collect();
    out.sort();
    let why = if out.is_empty() {
        "no account has room for it".to_owned()
    } else {
        let each: Vec<String> = out.into_iter().map(|(_, text)| text).collect();
        format!("{}; no other account has room", each.join("; "))
    };
    let message = format!(
        "nothing can take {tier} work now ({why}). `cdeck router status` shows when that changes"
    );
    (why, message)
}

/// The router's burst settings, from the table.
fn burst_of(router: &Router) -> Burst {
    let routing = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Burst {
        max_attempts: routing.table.burst_max_attempts as u64,
        max_wait_ms: routing.table.burst_max_wait_ms,
        quota_threshold_ms: routing.table.burst_quota_threshold_ms,
    }
}

/// What a committed reply needs beyond the upstream's answer.
struct Committing<'a> {
    target: &'a Resolved,
    attempt: usize,
    request: &'a Classified,
    /// The subagent the request belongs to, and its role.
    subagent: Option<&'a (String, Role)>,
    /// The session's login and the parsed request, for the command check on a helper's reply.
    login: &'a http::HeaderMap,
    parsed: Option<&'a Arc<ReadBody>>,
    started_at: u64,
    clock: Instant,
}

/// What selection is asked: the request's tier and needs, and a subagent's role.
fn ask_of<'a>(
    request: &'a Classified,
    body_bytes: usize,
    role: Option<Role>,
    body: Option<&'a ReadBody>,
) -> Ask<'a> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let guessed = (body_bytes as f64 / 3.7).ceil() as u64;
    // Our own harness counts from what the model last billed, and sets the reply's limit by it.
    let counted = request.size.filter(|_| request.native);
    Ask {
        tier: request.tier,
        session_profile: request.session_profile.as_deref(),
        native: request.native,
        wanted: Some(&request.normalized),
        needs_tools: request.needs_tools,
        prompt_tokens: counted.unwrap_or(guessed),
        max_tokens: request.max_tokens,
        role,
        body,
    }
}

/// The subagent a request belongs to, by its own word where a session of ours has started it, else
/// by the main agent's Agent call, and the role its type
/// works in (roles.json's map, as the last ranking pass read it). `None` for the main agent,
/// its helpers and Claude Code's own command check.
fn subagent_of(
    router: &Router,
    parsed: Option<&ReadBody>,
    request: &Classified,
) -> Option<(String, Role)> {
    if request.command_check {
        return None;
    }
    let agent = request.agent.clone().or_else(|| {
        let now_ms = crate::model::time::now_ms().unsigned_abs();
        router.attribution.agent_of(parsed?, request, now_ms)
    })?;
    let role = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot
        .roles
        .settings
        .role_of_agent(&agent);
    Some((agent, role))
}

/// What a ledger row says about the request, whoever answers it.
fn request_row(request: &Classified, subagent: Option<&(String, Role)>) -> Row {
    Row {
        tier: request.tier.as_str().into(),
        session: request.session_profile.clone(),
        request: request.id.clone(),
        team: request.team.clone(),
        why: request.why.clone(),
        command_check: request.command_check,
        agent: subagent.map(|(agent, _)| agent.clone()),
        role: subagent.map(|(_, role)| role.as_str().to_owned()),
        ..Row::default()
    }
}

/// The account a target's answer is filed under in the ledger: an Anthropic profile, a Google
/// project's identity (its counted windows read the rows back by it), a harness login.
fn ledger_account(router: &Router, request: &Classified, target: &Resolved) -> Option<String> {
    match target {
        Resolved::Session { .. } => request.session_profile.clone(),
        Resolved::Account {
            provider: ProviderId::Anthropic,
            profile,
            ..
        } => profile.clone(),
        Resolved::Account {
            profile: Some(profile),
            ..
        } => router
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .models
            .iter()
            .find(|account| account.name == *profile)
            .map(|account| account.identity.clone()),
        Resolved::Harness { login, .. } => Some(login.clone()),
        Resolved::Account { .. } => None,
    }
}

/// The login auto mode's command check goes to Claude with. A routed session's own
/// Authorization is the router's token (cdeck injects it), which Anthropic refuses, so
/// the check uses the session's own account login, as the router does for the session's
/// own turns; with no such login it keeps what the session sent.
fn check_logins(
    router: &Router,
    session_profile: Option<&str>,
    incoming: &http::HeaderMap,
) -> crate::router::check::CheckLogins {
    // The session's own login first; then (a session started outside a profile, an editor's,
    // or a login refused or rate-limited) the accounts ranked for T4 (haiku) work, in order.
    // Never the router's own token, which Anthropic refuses: the incoming headers only when
    // no account has a login.
    let ranked: Vec<String> = router
        .routing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot
        .ranked_anthropic(Tier::T4);
    let mut names: Vec<&str> = session_profile.into_iter().collect();
    for name in &ranked {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    let mut each: Vec<(Option<String>, http::HeaderMap)> = names
        .into_iter()
        .filter_map(|profile| Some((profile, router.logins.token(profile).ok()?)))
        .filter_map(|(profile, token)| {
            let value = http::HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
            Some((profile, value))
        })
        .take(crate::router::check::CHECK_LOGINS)
        .map(|(profile, value)| {
            // The session's identity goes with every login (crate::router::check::IDENTITY).
            let mut login = http::HeaderMap::new();
            for name in crate::router::check::IDENTITY {
                for value in incoming.get_all(name) {
                    login.append(name, value.clone());
                }
            }
            login.insert(http::header::AUTHORIZATION, value);
            (Some(profile.to_owned()), login)
        })
        .collect();
    if each.is_empty() {
        each.push((None, incoming.clone()));
    }
    crate::router::check::CheckLogins {
        source: Arc::clone(&router.logins),
        each,
    }
}

/// The request the router's own command check reads, for a reply it has to check: a helper's, to a
/// turn that carries auto mode's check. A harness task runs its own tools (under the research
/// policy), so it has no call to check.
fn to_check<'a>(
    request: &Classified,
    target: &Resolved,
    body: &'a ReadBody,
) -> Option<&'a Arc<serde_json::Value>> {
    if !request.auto_mode_check
        || target.is_anthropic()
        || matches!(target, Resolved::Harness { .. })
    {
        return None;
    }
    body.shared_tree()
}

/// The one place a response is committed (Node's `commit`): headers, then the
/// body, whole or streamed; a helper's reply to a turn that carries auto mode's
/// check gets the router's own verdicts folded in first.
async fn commit(router: &Router, upstream: Upstream, how: Committing<'_>) -> Response<Body> {
    let Committing {
        target,
        attempt,
        request,
        subagent,
        login,
        parsed,
        started_at,
        clock,
    } = how;
    let asked = parsed.and_then(|body| to_check(request, target, body));
    let status = upstream.status();
    // An answer binds the conversation where it was served, for its cache's lifetime (Node's bindConversation).
    if status.is_success() {
        let mut routing = router
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        routing.affinity.bind(
            &request.conversation_key(),
            target.key(),
            crate::model::time::now_ms().unsigned_abs(),
            Some(request.cache_ttl_ms),
        );
    }
    let via = via_of(target);
    let name = table_name(target).to_owned();
    let shown = if via == name {
        name.clone()
    } else {
        format!("{name}/{via}")
    };
    let answered = Answered {
        target: shown,
        tier: request.tier,
        model: &request.normalized,
        attempt,
        limits: if request.native {
            limits_of(router, target, &request.normalized)
        } else {
            Limits::default()
        },
    };
    let mut response = Response::new(Empty.boxed_unsync());
    *response.status_mut() = status;
    *response.headers_mut() = headers::downstream(upstream.headers(), &answered);
    let row = Row {
        at: started_at,
        target: Some(name),
        via: Some(via),
        attempts: attempt as u64,
        status: status.as_u16(),
        kind: Some(target.kind().into()),
        account: ledger_account(router, request, target),
        ..request_row(request, subagent)
    };
    match upstream {
        Upstream::Whole { body, .. } => {
            let body = match asked {
                Some(asked) => crate::router::check::checked_whole(
                    &body,
                    &router.checker,
                    &check_logins(router, request.session_profile.as_deref(), login),
                    asked,
                )
                .await
                .map_or(body, Bytes::from),
                None => body,
            };
            commit_whole(router, &body, row, clock, &request.normalized, response)
        }
        streaming => {
            let inner: Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>> = match asked {
                Some(asked) => Box::pin(crate::router::check::checked_stream(
                    streaming.into_stream(),
                    Arc::clone(&router.checker),
                    check_logins(router, request.session_profile.as_deref(), login),
                    Arc::clone(asked),
                )),
                None => streaming.into_stream(),
            };
            let tapped = Tapped {
                inner,
                tap: Some(Tap::new()),
                ledger: router
                    .home
                    .clone()
                    .map(|home| (home, row, clock, request.normalized.clone())),
                control: Arc::clone(&router.control),
                attribution: Arc::clone(&router.attribution),
            };
            *response.body_mut() =
                BodyExt::boxed_unsync(StreamBody::new(tapped.map(|chunk| chunk.map(Frame::data))));
            response
        }
    }
}

/// A JSON reply is small and whole (Node's `commitWhole`): record it, send it.
fn commit_whole(
    router: &Router,
    text: &Bytes,
    mut row: Row,
    clock: Instant,
    normalized: &str,
    mut response: Response<Body>,
) -> Response<Body> {
    let read = crate::router::sse::whole_usage(text);
    if row.status < 300
        && let Ok(reply) = serde_json::from_slice::<serde_json::Value>(text)
    {
        router.attribution.expect(
            crate::router::attribution::agent_calls_in(&reply),
            crate::model::time::now_ms().unsigned_abs(),
        );
    }
    row.ms = elapsed_ms(clock);
    row.model = read
        .as_ref()
        .and_then(|r| r.model.clone())
        .or_else(|| Some(normalized.to_owned()));
    row.usage = read.as_ref().map(|r| r.usage.clone());
    row.dropped = read.as_ref().map_or(0, |r| r.dropped);
    if row.status >= 400 {
        row.error = ledger::error_summary(&String::from_utf8_lossy(text));
    }
    router.record(&row);
    *response.body_mut() = full(text.clone());
    response
}

fn elapsed_ms(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Router {
    fn record(&self, row: &Row) {
        self.control.remember(row.to_value());
        if let Some(home) = &self.home {
            ledger::append(home, row);
        }
    }
}

/// An empty body, before the stream replaces it.
struct Empty;

impl hyper::body::Body for Empty {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        Poll::Ready(None)
    }
}

const BROKE_OFF: &str = "the reply broke off; its output is counted by its text";

/// The upstream's bytes, unchanged, read by the tap on the way past. When the
/// stream ends or the client goes away (dropped), the tap's reading is final.
struct Tapped {
    inner: Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>,
    tap: Option<Tap>,
    /// Where the row goes, the row so far, the request's clock and its normalised model.
    ledger: Option<(std::path::PathBuf, Row, Instant, String)>,
    /// The page's ring of recent rows, which a finished stream's row joins too.
    control: Arc<crate::router::control::Control>,
    /// Where an Agent call the stream carries is announced, as soon as its block ends.
    attribution: Arc<crate::router::attribution::Attribution>,
}

impl Stream for Tapped {
    type Item = std::io::Result<Bytes>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let calls = self.tap.as_mut().map(|tap| {
                    tap.read(&chunk);
                    tap.take_agent_calls()
                });
                if let Some(calls) = calls.filter(|c| !c.is_empty()) {
                    self.attribution
                        .expect(calls, crate::model::time::now_ms().unsigned_abs());
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error))),
            Poll::Ready(None) => {
                self.finish();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Tapped {
    /// The stream ended or the client went away: the row with what the tap saw (Node's commit `finally`).
    fn finish(&mut self) {
        let Some(tap) = self.tap.take() else { return };
        let seen = tap.finish();
        let Some((home, mut row, clock, normalized)) = self.ledger.take() else {
            return;
        };
        row.ms = elapsed_ms(clock);
        row.model = seen.model.clone().or(Some(normalized));
        // A stream that answered and never said what it cost is unknown, never zero.
        let part = seen.output_of_a_part();
        if seen.usage_seen || row.status >= 300 {
            row.usage = Some(Usage {
                input: seen.usage.input_tokens,
                output: part.unwrap_or(seen.usage.output_tokens),
                cache_read: seen.usage.cache_read_input_tokens,
                cache_creation: seen.usage.cache_creation_input_tokens,
            });
        } else {
            tracing::warn!("a stream carried no usage event");
        }
        row.dropped = seen.dropped_thinking;
        // Node's errorDetail: the error event's message, else its type.
        row.error = seen
            .error
            .map(|(kind, message)| if message.is_empty() { kind } else { message })
            .or_else(|| part.map(|_| BROKE_OFF.to_owned()));
        self.control.remember(row.to_value());
        ledger::append(&home, &row);
    }
}

impl Drop for Tapped {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {

    struct OneLogin;

    impl Logins for OneLogin {
        fn token(&self, profile: &str) -> Result<String, String> {
            ["work", "spare", "third", "fourth"]
                .contains(&profile)
                .then(|| format!("oauth-of-{profile}"))
                .ok_or_else(|| "no login".to_owned())
        }

        fn refuse(&self, _token: &str) {}

        fn renewing(&self) -> bool {
            false
        }
    }

    #[test]
    fn our_own_harness_is_believed_about_its_size_and_nobody_else_is() {
        let said = |native: bool, size: &'static str| {
            let mut headers = http::HeaderMap::new();
            headers.insert("x-cdeck-size", http::HeaderValue::from_static(size));
            let mut request = Classified::read(None, &headers, &Tiers::built_in());
            request.native = native;
            ask_of(&request, 370_000, None, None).prompt_tokens
        };
        assert_eq!(said(true, "1200"), 1_200);
        assert_eq!(said(false, "1200"), 100_000, "a client is not asked");
        assert_eq!(said(true, "many"), 100_000, "no number is no count");
    }

    #[test]
    fn the_command_check_goes_with_real_logins_the_sessions_first_never_the_routers_token() {
        let mut router = Router::new("zcr_router".into(), "http://127.0.0.1:9");
        router.logins = Arc::new(OneLogin);
        let mut incoming = http::HeaderMap::new();
        incoming.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("Bearer zcr_router"),
        );
        incoming.insert(
            "user-agent",
            http::HeaderValue::from_static("claude-cli/2.1 (external, cli)"),
        );
        incoming.insert(
            "anthropic-beta",
            http::HeaderValue::from_static("claude-code-20250219"),
        );
        incoming.insert("x-stainless-os", http::HeaderValue::from_static("MacOS"));
        let own = &check_logins(&router, Some("work"), &incoming).each[0].1;
        assert_eq!(
            own["user-agent"], "claude-cli/2.1 (external, cli)",
            "the session's identity goes along"
        );
        assert_eq!(own["anthropic-beta"], "claude-code-20250219");
        assert!(
            own.get("x-stainless-os").is_none(),
            "nothing else of the session's"
        );
        let auth = |logins: crate::router::check::CheckLogins| -> Vec<String> {
            logins
                .each
                .iter()
                .map(|(_, l)| l[http::header::AUTHORIZATION].to_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            auth(check_logins(&router, Some("work"), &incoming)),
            ["Bearer oauth-of-work"]
        );
        assert_eq!(
            auth(check_logins(&router, Some("gone"), &incoming)),
            ["Bearer zcr_router"],
            "no login anywhere: what the session sent"
        );
        // An editor's session has no profile: the accounts ranked for T4 (haiku) work, in
        // order, without repeats and without accounts that have no login.
        router.routing.lock().unwrap().snapshot.ranked.insert(
            Tier::T4,
            vec![
                "spare".into(),
                "gone".into(),
                "work".into(),
                "third".into(),
                "fourth".into(),
            ],
        );
        assert_eq!(
            auth(check_logins(&router, None, &incoming)),
            [
                "Bearer oauth-of-spare",
                "Bearer oauth-of-work",
                "Bearer oauth-of-third"
            ]
        );
        assert_eq!(
            auth(check_logins(&router, Some("work"), &incoming)),
            [
                "Bearer oauth-of-work",
                "Bearer oauth-of-spare",
                "Bearer oauth-of-third"
            ],
            "the session's own login first, then the order, at most three"
        );
    }

    use super::*;

    #[test]
    fn answers_only_on_loopback_names() {
        let host = |h: &str| http::HeaderValue::from_str(h).unwrap();
        assert!(loopback_host(Some(&host("127.0.0.1:34317")), 34317));
        assert!(loopback_host(Some(&host("localhost")), 34317));
        assert!(loopback_host(Some(&host("[::1]:34317")), 34317));
        assert!(
            !loopback_host(Some(&host("127.0.0.1:9999")), 34317),
            "another port"
        );
        assert!(
            !loopback_host(Some(&host("evil.example:34317")), 34317),
            "a rebinding name"
        );
        assert!(!loopback_host(None, 34317));
    }

    #[tokio::test]
    async fn a_port_that_somebody_answers_on_is_not_taken_from_them() {
        let first = bind(0, Listen::Local).await.unwrap();
        let port = first.local_addr().unwrap().port();
        let second = bind(port, Listen::All).await;
        assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        drop(first);
        assert!(bind(port, Listen::Local).await.is_ok(), "it is free again");
    }

    #[test]
    fn answers_the_network_by_ip_or_its_own_names_only() {
        let host = |h: &str| http::HeaderValue::from_str(h).unwrap();
        let names = vec!["studio".to_owned(), "studio.local".to_owned()];
        let ok = |h: &str| network_host(Some(&host(h)), 34317, &names);
        assert!(ok("192.168.1.20:34317") && ok("100.101.102.103:34317") && ok("[fd7a::1]:34317"));
        assert!(ok("studio.local:34317") && ok("STUDIO:34317"));
        assert!(!ok("evil.example:34317"), "a rebinding name");
        assert!(!ok("192.168.1.20:9999"), "another port");
        assert_eq!(Listen::from_setting(None), Listen::All);
        assert_eq!(Listen::from_setting(Some("local")), Listen::Local);
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    fn routing_with(accounts: &serde_json::Value) -> Routing {
        let mut routing = Routing::default();
        routing.snapshot.standing = json!({ "tiers": {}, "accounts": accounts });
        routing
    }

    #[test]
    fn a_refusals_sit_out_labels_an_account_nothing_else_keeps_out() {
        let mut routing = routing_with(&json!([
            { "name": "free", "locked": null },
            { "name": "mine", "locked": { "until": null, "why": null, "source": "manual" } },
            { "name": "other", "locked": null },
        ]));
        let now = 1_000;
        routing
            .penalties
            .penalise("free", Some(5_000), "rate limited", now, None, None);
        routing
            .penalties
            .penalise("free", Some(9_000), "overloaded", now, None, None);
        routing
            .penalties
            .penalise("mine", Some(5_000), "rate limited", now, None, None);
        routing.penalties.penalise(
            "other",
            Some(5_000),
            "opus spent",
            now,
            Some(Tier::T2),
            None,
        );
        let accounts = ranking(&routing, now)["accounts"].clone();
        assert_eq!(
            accounts[0]["locked"],
            json!({ "until": 10_000, "why": "overloaded", "source": "penalty" }),
            "the sit-out that ends last"
        );
        assert_eq!(
            accounts[1]["locked"]["source"], "manual",
            "a hand lock keeps the label"
        );
        assert_eq!(
            accounts[2]["locked"],
            serde_json::Value::Null,
            "one tier sitting out is not the account"
        );
        assert_eq!(
            ranking(&routing, 20_000)["accounts"][0]["locked"],
            serde_json::Value::Null,
            "ended"
        );
    }
}
