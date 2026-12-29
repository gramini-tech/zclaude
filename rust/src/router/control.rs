//! The control plane under `/__cdeck/` (Node's router/control.js, port spec
//! 6.2): who is asking (the router token as a bearer is the CLI; a page
//! cookie is the browser), one-time tickets that open the local page, its
//! fixed asset map, and the read endpoints the page re-reads when the daemon
//! announces a change. No CORS, ever.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use serde_json::{Value, json};

use super::signed;
use crate::carried::{Carried, carried};

type Body = UnsyncBoxBody<Bytes, std::io::Error>;

const TICKET_MS: u64 = 60_000;
const RECENT_CAP: usize = 500;
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; manifest-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";
/// The app's own page may be framed by the editor's webview (and the workbench that hosts it, which
/// frame-ancestors checks too) and by nothing else. A frame is
/// cross-site, so only a session minted for it (`ticket?embed=1`) has cookies a frame can send.
const APP_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; frame-src 'self'; manifest-src 'self'; worker-src 'self'; form-action 'none'; frame-ancestors vscode-webview: vscode-file:; base-uri 'none'";

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// The command line, holding the router token.
    Cli,
    /// The browser, holding a page session (and its CSRF value for writes).
    Ui { csrf: String },
}

/// What the management page reads from, and later asks of, the machine. The
/// daemon implements it over its machine layer; the page and the CLI go
/// through the same core code, so they cannot disagree.
pub trait App: Send + Sync {
    /// The permission mode, the kill switch, the non-Anthropic profiles and the version (the
    /// daemon adds the accounts from its live snapshot).
    fn overview(&self) -> Value;

    /// One call of the API under `/__cdeck/api/`, answered by the area that
    /// owns its path (`None`: no area does). Runs off the async runtime.
    fn call(
        &self,
        call: &crate::model::api::Call,
        emit: &(dyn Fn(Value) + Send + Sync),
    ) -> Option<crate::model::api::Reply> {
        let _ = (call, emit);
        None
    }
}

/// The read endpoints the control plane answers itself; every other `api/` path goes to the [`App`].
pub const OWN_API: [&str; 3] = ["/api/state", "/api/overview", "/api/log"];

/// The control plane's own state.
#[derive(Default)]
pub struct Control {
    /// Ticket to (expiry, whether the page it opens is framed by the editor).
    tickets: Mutex<HashMap<String, (u64, bool)>>,
    /// The phones and browsers that are signed in to stay.
    pub devices: std::sync::Arc<crate::phone::devices::Devices>,
    /// The ledger rows this router recorded, newest last (Node's in-memory ring).
    pub recent: Mutex<VecDeque<Value>>,
    /// The machine, for the management page (none in tests of the plane itself).
    app: Option<std::sync::Arc<dyn App>>,
    /// Changes announced to `api/events` followers (the console, the extension, a CLI waiting on a flow).
    pub events: Events,
}

/// The change feed behind `api/events`: every write's announcement, fanned out
/// to whoever follows. A follower too slow to keep up skips to the newest.
pub struct Events {
    tx: tokio::sync::broadcast::Sender<Value>,
    beat: std::sync::Arc<Beat>,
}

/// When `request` last announced, and whether one is waiting to.
#[derive(Default)]
struct Beat {
    last_ms: std::sync::atomic::AtomicU64,
    pending: std::sync::atomic::AtomicBool,
}

/// Routed requests are announced at most this often (owner, 21 Dec 2026: live, coalesced).
const REQUEST_EVERY_MS: u64 = 1_000;

impl Default for Events {
    fn default() -> Self {
        Self {
            tx: tokio::sync::broadcast::channel(256).0,
            beat: std::sync::Arc::default(),
        }
    }
}

impl Events {
    /// Announce a change; nobody following is not an error.
    pub fn emit(&self, event: Value) {
        let _ = self.tx.send(event);
    }

    /// How many follow.
    #[must_use]
    pub fn followers(&self) -> usize {
        self.tx.receiver_count()
    }

    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    /// Announce that a routed request finished (`{"kind":"request"}`), at most once a
    /// second: the first after a quiet second goes at once, the rest of that second fold
    /// into one announcement at its end, so a busy session never makes clients re-read
    /// per request.
    pub fn request(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        let now = crate::model::time::now_ms().unsigned_abs();
        let last = self.beat.last_ms.load(SeqCst);
        if now.saturating_sub(last) >= REQUEST_EVERY_MS {
            self.beat.last_ms.store(now, SeqCst);
            self.emit(json!({ "kind": "request" }));
            return;
        }
        if self.beat.pending.swap(true, SeqCst) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // No runtime (a test of the plane alone): the next request after the second announces.
            self.beat.pending.store(false, SeqCst);
            return;
        };
        let wait = REQUEST_EVERY_MS.saturating_sub(now.saturating_sub(last));
        let (tx, beat) = (self.tx.clone(), std::sync::Arc::clone(&self.beat));
        runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            beat.last_ms
                .store(crate::model::time::now_ms().unsigned_abs(), SeqCst);
            beat.pending.store(false, SeqCst);
            let _ = tx.send(json!({ "kind": "request" }));
        });
    }
}

/// One module of the console: its served path, its content type and its bytes.
macro_rules! module {
    ($name:literal) => {
        (
            concat!("/app/", $name),
            JS,
            carried!(concat!("app/", $name)),
        )
    };
}

/// Whether a write has a type that a form of another site cannot send: JSON, or bytes.
fn is_not_of_a_form(kind: &str) -> bool {
    kind.contains("application/json") || kind.contains("application/octet-stream")
}

const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const PNG: &str = "image/png";
const HTML: &str = "text/html; charset=utf-8";

/// The pages, compiled into the binary from this crate's own assets: no Node,
/// no files and nothing from outside the crate at run time. `/app` is the
/// management app (assets/app: the shell and, under `pages/`, one module per
/// page). The favicon is drawn once by Node's logo code
/// (rust/goldens/router).
const PAGE: &[(&str, &str, Carried)] = &[
    ("/app", HTML, carried!("app/index.html")),
    ("/app/app.css", CSS, carried!("app/app.css")),
    ("/app/favicon.svg", "image/svg+xml", carried!("favicon.svg")),
    (
        "/app/manifest.webmanifest",
        "application/manifest+json",
        carried!("app/manifest.webmanifest"),
    ),
    ("/app/icon-192.png", PNG, carried!("app/icon-192.png")),
    ("/app/icon-512.png", PNG, carried!("app/icon-512.png")),
    module!("worker.js"),
    module!("enter.js"),
    module!("api.js"),
    module!("app.js"),
    module!("asks.js"),
    module!("blocks.js"),
    module!("dialog.js"),
    module!("dom.js"),
    module!("format.js"),
    module!("markdown.js"),
    module!("notices.js"),
    module!("reading.js"),
    module!("shell.js"),
    module!("state.js"),
    module!("ui.js"),
    module!("pages/add.js"),
    module!("pages/attach.js"),
    module!("pages/composer.js"),
    module!("pages/deck.js"),
    module!("pages/devices.js"),
    module!("pages/lock.js"),
    module!("pages/login-panel.js"),
    module!("pages/overview.js"),
    module!("pages/profile-detail.js"),
    module!("pages/profiles.js"),
    module!("pages/roles.js"),
    module!("pages/router-tables.js"),
    module!("pages/router.js"),
    module!("pages/session.js"),
    module!("pages/sessions.js"),
    module!("pages/settings.js"),
    module!("pages/sign-in.js"),
    module!("pages/stats.js"),
    module!("pages/sync.js"),
    module!("pages/list-panel.js"),
    module!("pages/team-log.js"),
    module!("pages/updates.js"),
];

/// What a browser gets that is not signed in: the page that takes a code, and what makes it an app
/// of its own. A phone reads the last two without a cookie.
const ENTER: Carried = carried!("app/enter.html");
const FOR_ANYBODY: [&str; 6] = [
    "/app/app.css",
    "/app/favicon.svg",
    "/app/icon-192.png",
    "/app/icon-512.png",
    "/app/manifest.webmanifest",
    "/app/enter.js",
];
/// The cookie that a page shows, and the one that it reads and repeats with each write.
const PAGE_COOKIE: &str = "cdeck_router_ui";
const CSRF_COOKIE: &str = "cdeck_router_csrf";

fn page_of(path: &str) -> Option<Response<Body>> {
    let (_, kind, file) = PAGE.iter().find(|(served, ..)| *served == path)?;
    Some(reply(StatusCode::OK, kind, Bytes::from(file.bytes())))
}

/// The page's session, as its cookie names it.
#[must_use]
pub fn page_id(headers: &HeaderMap) -> Option<&str> {
    cookie(headers, PAGE_COOKIE)
}

/// Sign the page in that gets this answer.
pub fn cookies(headers: &mut HeaderMap, (id, csrf): (&str, &str), site: &str, lasts_ms: u64) {
    let age = lasts_ms / 1000;
    for cookie in [
        format!("{PAGE_COOKIE}={id}; Path=/__cdeck/; HttpOnly; {site}; Max-Age={age}"),
        format!("{CSRF_COOKIE}={csrf}; Path=/__cdeck/; {site}; Max-Age={age}"),
    ] {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            headers.append("set-cookie", value);
        }
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 24];
    let _ = getrandom::fill(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// A control reply with Node's headers: JSON (2-space) or plain text, never cached, never framed.
#[must_use]
pub fn send(status: StatusCode, body: &Value) -> Response<Body> {
    let text = match body {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    let kind = if body.is_string() {
        "text/plain; charset=utf-8"
    } else {
        "application/json"
    };
    reply(status, kind, Bytes::from(text))
}

fn reply(status: StatusCode, kind: &str, body: Bytes) -> Response<Body> {
    let mut response = Response::new(
        Full::new(body)
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if let Ok(kind) = HeaderValue::from_str(kind) {
        headers.insert("content-type", kind);
    }
    never_a_page(headers);
    response
}

/// The right time as the page is to have it, in milliseconds since the epoch.
const NOW: &str = "x-cdeck-now";

/// An answer of the API is data: a browser neither keeps it nor runs what is in it.
pub fn never_a_page(headers: &mut HeaderMap) {
    for (name, value) in [
        ("cache-control", "no-store"),
        ("content-security-policy", CSP),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    // The device that shows the page may go by another time.
    headers.insert(NOW, HeaderValue::from(crate::model::time::now_ms()));
}

fn error(status: StatusCode, message: &str) -> Response<Body> {
    send(status, &json!({ "error": message }))
}

/// A cookie's value from the `cookie` header.
fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// What the request asks the control plane for.
pub struct Asked<'a> {
    pub method: &'a Method,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub headers: &'a HeaderMap,
}

/// What the handler needs from the router.
pub struct Context<'a> {
    pub token: &'a str,
    pub port: u16,
    /// The `Host` the caller named (already checked), so a link minted over the LAN opens over the LAN.
    pub host: &'a str,
    /// It came by the address with `https` that `cdeck setup phone` was given.
    pub is_front: bool,
    pub now_ms: u64,
    /// `/api/state`'s body, built by the router (table, accounts, sitting out).
    pub state: &'a dyn Fn() -> Value,
}

impl Context<'_> {
    /// Where the page that is asked for lives, as a browser names it.
    #[must_use]
    pub fn origin(&self) -> String {
        let scheme = if self.is_front { "https" } else { "http" };
        format!("{scheme}://{}", self.host)
    }
}

impl Control {
    /// A control plane whose page reads `app`, and that keeps who is signed in under `home`.
    #[must_use]
    pub fn with_app(app: std::sync::Arc<dyn App>, home: &crate::model::paths::Home) -> Self {
        let devices = crate::phone::devices::Devices::of(home);
        Self {
            app: Some(app),
            devices: std::sync::Arc::new(devices),
            ..Self::default()
        }
    }

    /// Record a ledger row in the ring the page reads.
    pub fn remember(&self, row: Value) {
        let mut recent = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recent.push_back(row);
        while recent.len() > RECENT_CAP {
            recent.pop_front();
        }
        drop(recent);
        self.events.request();
    }

    fn principal(&self, headers: &HeaderMap, token: &str, now: u64) -> Option<Principal> {
        let bearer = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if bearer.is_some_and(|b| same(b.trim(), token)) {
            return Some(Principal::Cli);
        }
        let id = page_id(headers)?;
        signed::known(token, id, now)
            .or_else(|| self.devices.known(id, now).map(|(_, csrf)| csrf))
            .map(|csrf| Principal::Ui { csrf })
    }

    /// The app the API calls go to.
    #[must_use]
    pub fn app(&self) -> Option<&std::sync::Arc<dyn App>> {
        self.app.as_ref()
    }

    /// Whether an API call may proceed: a known principal, and for a page's
    /// write an Origin that is the Host the page was opened on, a JSON content
    /// type and the session's CSRF header (Node's `writeAllowed`; each check
    /// stops a different attack). The refusal is the response to send.
    pub fn admit(
        &self,
        asked: &Asked<'_>,
        context: &Context<'_>,
    ) -> Result<Principal, Response<Body>> {
        let Some(principal) = self.principal(asked.headers, context.token, context.now_ms) else {
            return Err(error(
                StatusCode::UNAUTHORIZED,
                "open this page with `cdeck open`",
            ));
        };
        let Principal::Ui { csrf } = &principal else {
            return Ok(principal);
        };
        if asked.method == Method::GET {
            return Ok(principal);
        }
        let header = |name: &str| {
            asked
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
        };
        let origin = header("origin");
        if !origin.is_empty() && origin != context.origin() {
            return Err(error(
                StatusCode::FORBIDDEN,
                "that origin is not this daemon",
            ));
        }
        if !is_not_of_a_form(header("content-type")) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "a JSON content type is required, or bytes",
            ));
        }
        if !same(header("x-cdeck-csrf"), csrf) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "the CSRF header did not match this session",
            ));
        }
        Ok(principal)
    }

    /// One control request. `None` for paths that are not the control plane's.
    pub fn handle(&self, asked: &Asked<'_>, context: &Context<'_>) -> Response<Body> {
        let now = context.now_ms;
        let route = (
            asked.method.as_str(),
            asked.path.trim_start_matches("/__cdeck"),
        );
        if let ("GET", "/app") = route
            && let Some(ticket) = asked
                .query
                .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("ticket=")))
        {
            return self.open_page(ticket, context.token, now);
        }
        if route.0 == "GET"
            && FOR_ANYBODY.contains(&route.1)
            && let Some(served) = page_of(route.1)
        {
            return served;
        }
        let Some(principal) = self.principal(asked.headers, context.token, now) else {
            if let ("GET", "/app") = route {
                return reply(StatusCode::UNAUTHORIZED, HTML, Bytes::from(ENTER.bytes()));
            }
            return error(
                StatusCode::UNAUTHORIZED,
                "open this page with `cdeck router open`",
            );
        };
        match route {
            ("POST", "/ticket") => {
                if principal != Principal::Cli {
                    return error(
                        StatusCode::FORBIDDEN,
                        "only the command line can mint a link",
                    );
                }
                let ticket = random_id();
                let embed = asked
                    .query
                    .is_some_and(|q| q.split('&').any(|p| p == "embed=1"));
                self.tickets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(ticket.clone(), (now + TICKET_MS, embed));
                let url = format!("{}/__cdeck/app?ticket={ticket}", context.origin());
                send(
                    StatusCode::OK,
                    &json!({ "ticket": ticket, "url": url, "expiresInMs": TICKET_MS }),
                )
            }
            ("GET", page) if PAGE.iter().any(|(path, ..)| *path == page) => {
                let Some(mut served) = page_of(page) else {
                    return error(StatusCode::NOT_FOUND, "no such endpoint");
                };
                match page {
                    "/app" => self.open(&mut served, asked, context),
                    // The worker answers for the page above its own folder too.
                    "/app/worker.js" => {
                        served.headers_mut().insert(
                            "service-worker-allowed",
                            HeaderValue::from_static("/__cdeck/app"),
                        );
                    }
                    _ => {}
                }
                served
            }
            ("GET", "/api/state") => send(StatusCode::OK, &(context.state)()),
            ("GET", "/api/overview") => {
                let mut overview = self
                    .app
                    .as_ref()
                    .map_or_else(|| json!({}), |app| app.overview());
                if let Some(fields) = overview.as_object_mut() {
                    let state = (context.state)();
                    fields.insert(
                        "router".to_owned(),
                        state.get("router").cloned().unwrap_or_default(),
                    );
                    // The accounts as the ranker last saw them: the one live copy every client reads.
                    fields.insert(
                        "accounts".to_owned(),
                        state
                            .pointer("/ranking/accounts")
                            .filter(|a| a.is_array())
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                    );
                }
                send(StatusCode::OK, &overview)
            }
            ("GET", "/api/log") => self.log(asked),
            _ => error(StatusCode::NOT_FOUND, "no such endpoint"),
        }
    }

    /// The newest requests, 50 of them where it is not said how many.
    fn log(&self, asked: &Asked<'_>) -> Response<Body> {
        let wanted = asked
            .query
            .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("n=")))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(50);
        let recent = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let newest = recent.iter().rev().take(wanted.min(RECENT_CAP));
        let entries: Vec<Value> = newest.cloned().collect();
        send(StatusCode::OK, &json!({ "entries": entries }))
    }

    /// The app's own page: it may be framed by the editor, and a device that is signed in to stay
    /// stays for as long again from now.
    fn open(&self, served: &mut Response<Body>, asked: &Asked<'_>, context: &Context<'_>) {
        let headers = served.headers_mut();
        headers.insert("content-security-policy", HeaderValue::from_static(APP_CSP));
        if let Some(id) = page_id(asked.headers)
            && let Some((_, csrf)) = self.devices.known(id, context.now_ms)
        {
            let site = if context.is_front {
                "SameSite=Strict; Secure"
            } else {
                "SameSite=Strict"
            };
            cookies(headers, (id, &csrf), site, crate::phone::devices::STAYS_MS);
        }
    }

    /// A ticket from the CLI becomes a page session: 303 to the page with the two cookies.
    fn open_page(&self, ticket: &str, token: &str, now: u64) -> Response<Body> {
        let valid = self
            .tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(ticket)
            .filter(|(until, _)| *until > now);
        let Some((_, embed)) = valid else {
            return error(
                StatusCode::FORBIDDEN,
                "that link has been used or has expired",
            );
        };
        let (id, csrf) = signed::new(token, now, &random_id());
        let mut response = reply(
            StatusCode::SEE_OTHER,
            "text/plain; charset=utf-8",
            Bytes::new(),
        );
        // Framed by the editor: a cross-site context, where only a partitioned cookie is sent back.
        let site = if embed {
            "SameSite=None; Secure; Partitioned"
        } else {
            "SameSite=Strict"
        };
        let headers = response.headers_mut();
        headers.insert("location", HeaderValue::from_static("/__cdeck/app"));
        cookies(headers, (&id, &csrf), site, signed::LASTS_MS);
        response
    }
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn routed_requests_are_announced_at_most_once_a_second() {
        let control = Control::default();
        let mut feed = control.events.subscribe();
        for n in 0..5 {
            control.remember(json!({ "at": n }));
        }
        assert_eq!(
            feed.recv().await.unwrap(),
            json!({ "kind": "request" }),
            "the first at once"
        );
        assert!(
            feed.try_recv().is_err(),
            "the other four wait for the second's end"
        );
        let trailing = tokio::time::timeout(std::time::Duration::from_millis(1_500), feed.recv())
            .await
            .expect("one announcement at the second's end")
            .unwrap();
        assert_eq!(trailing, json!({ "kind": "request" }));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(feed.try_recv().is_err(), "five requests, two announcements");
        assert_eq!(control.recent.lock().unwrap().len(), 5);
    }

    use super::*;

    const TOKEN: &str = "zcr_test-token-0123456789abcdef";

    fn ask<'a>(
        method: &'a Method,
        path: &'a str,
        query: Option<&'a str>,
        headers: &'a HeaderMap,
    ) -> Asked<'a> {
        Asked {
            method,
            path,
            query,
            headers,
        }
    }

    fn body(response: Response<Body>) -> Value {
        let bytes = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(response.into_body().collect())
            .unwrap()
            .to_bytes();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    #[test]
    fn a_link_minted_for_the_editor_sets_cookies_a_frame_sends_and_only_the_app_page_may_be_framed()
    {
        let control = Control::default();
        let state = || json!({ "router": { "port": 1 } });
        let context = Context {
            token: TOKEN,
            port: 34_317,
            host: "127.0.0.1:34317",
            is_front: false,
            now_ms: 1_000,
            state: &state,
        };
        let (post, get) = (Method::POST, Method::GET);
        let mut cli = HeaderMap::new();
        cli.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap(),
        );
        let cookies_of = |embed: Option<&str>| {
            let minted =
                body(control.handle(&ask(&post, "/__cdeck/ticket", embed, &cli), &context));
            let query = format!("ticket={}", minted["ticket"].as_str().unwrap());
            let opened = control.handle(&ask(&get, "/__cdeck/app", Some(&query), &cli), &context);
            opened
                .headers()
                .get_all("set-cookie")
                .iter()
                .map(|v| v.to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let plain = cookies_of(None);
        assert!(
            plain
                .iter()
                .all(|c| c.contains("SameSite=Strict") && !c.contains("None"))
        );
        let framed = cookies_of(Some("embed=1"));
        assert_eq!(framed.len(), 2);
        assert!(
            framed
                .iter()
                .all(|c| c.contains("SameSite=None; Secure; Partitioned"))
        );
        assert!(
            framed[0].contains("HttpOnly"),
            "the session stays out of the page's reach"
        );
        let page = control.handle(&ask(&get, "/__cdeck/app", None, &cli), &context);
        assert_eq!(page.headers()["content-security-policy"], APP_CSP);
        assert!(APP_CSP.contains("frame-ancestors vscode-webview:"));
        let script = control.handle(&ask(&get, "/__cdeck/app/app.js", None, &cli), &context);
        assert_eq!(script.headers()["content-security-policy"], CSP);
        assert!(CSP.contains("frame-ancestors 'none'"));
    }

    #[test]
    fn opens_the_page_from_a_one_time_ticket_only_the_cli_can_mint() {
        let control = Control::default();
        let state = || json!({ "router": { "port": 1 } });
        let context = Context {
            token: TOKEN,
            port: 34_317,
            host: "127.0.0.1:34317",
            is_front: false,
            now_ms: 1_000,
            state: &state,
        };
        let (post, get) = (Method::POST, Method::GET);
        let mut cli = HeaderMap::new();
        cli.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap(),
        );
        let none = HeaderMap::new();
        assert_eq!(
            control
                .handle(&ask(&post, "/__cdeck/ticket", None, &none), &context)
                .status(),
            401
        );
        let minted = body(control.handle(&ask(&post, "/__cdeck/ticket", None, &cli), &context));
        let ticket = minted["ticket"].as_str().unwrap().to_owned();
        assert!(
            minted["url"]
                .as_str()
                .unwrap()
                .starts_with("http://127.0.0.1:34317/__cdeck/app?ticket=")
        );
        let query = format!("ticket={ticket}");
        let opened = control.handle(&ask(&get, "/__cdeck/app", Some(&query), &none), &context);
        assert_eq!(opened.status(), 303);
        assert_eq!(
            opened.headers()["location"],
            "/__cdeck/app",
            "the one page the ticket opens"
        );
        let cookies: Vec<String> = opened
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert!(
            cookies[0].starts_with("cdeck_router_ui=")
                && cookies[0].contains("HttpOnly; SameSite=Strict")
        );
        assert_eq!(opened.headers()["content-security-policy"], CSP);
        assert_eq!(
            control
                .handle(&ask(&get, "/__cdeck/app", Some(&query), &none), &context)
                .status(),
            403,
            "one use only"
        );
        let id = cookies[0]
            .trim_start_matches("cdeck_router_ui=")
            .split(';')
            .next()
            .unwrap();
        let mut page = HeaderMap::new();
        page.insert(
            "cookie",
            HeaderValue::from_str(&format!("other=1; cdeck_router_ui={id}")).unwrap(),
        );
        assert_eq!(
            control
                .handle(&ask(&post, "/__cdeck/ticket", None, &page), &context)
                .status(),
            403,
            "the page cannot mint"
        );
        assert_eq!(
            body(control.handle(&ask(&get, "/__cdeck/api/state", None, &page), &context))["router"]
                ["port"],
            1
        );
        assert_eq!(
            control
                .handle(&ask(&get, "/__cdeck/nope", None, &page), &context)
                .status(),
            404
        );
        let again = Control::default();
        let state_now = ask(&get, "/__cdeck/api/state", None, &page);
        assert_eq!(
            again.handle(&state_now, &context).status(),
            200,
            "a daemon that started again knows the page that is open"
        );
        let other = Context {
            token: "zcr_another-token",
            ..context
        };
        assert_eq!(again.handle(&state_now, &other).status(), 401);
    }

    #[test]
    fn node_s_page_is_gone_and_the_app_serves_its_own_favicon() {
        let control = Control::default();
        let state = || json!({});
        let context = Context {
            token: TOKEN,
            port: 34_317,
            host: "127.0.0.1:34317",
            is_front: false,
            now_ms: 1_000,
            state: &state,
        };
        let (post, get) = (Method::POST, Method::GET);
        let mut cli = HeaderMap::new();
        cli.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap(),
        );
        let minted = body(control.handle(&ask(&post, "/__cdeck/ticket", None, &cli), &context));
        let query = format!("ticket={}", minted["ticket"].as_str().unwrap());
        let opened = control.handle(&ask(&get, "/__cdeck/app", Some(&query), &cli), &context);
        let first_cookie = opened
            .headers()
            .get_all("set-cookie")
            .iter()
            .next()
            .unwrap();
        let id = first_cookie
            .to_str()
            .unwrap()
            .trim_start_matches("cdeck_router_ui=")
            .split(';')
            .next()
            .unwrap();
        let mut page = HeaderMap::new();
        page.insert(
            "cookie",
            HeaderValue::from_str(&format!("cdeck_router_ui={id}")).unwrap(),
        );
        for gone in ["/__cdeck/ui", "/__cdeck/ui/app.js", "/__cdeck/ui/app.css"] {
            assert_eq!(
                control
                    .handle(&ask(&get, gone, None, &page), &context)
                    .status(),
                404,
                "Node's page is gone; {gone} is not served"
            );
        }
        let favicon = control.handle(
            &ask(&get, "/__cdeck/app/favicon.svg", None, &page),
            &context,
        );
        assert_eq!(favicon.status(), 200);
        assert_eq!(favicon.headers()["content-type"], "image/svg+xml");
    }

    #[test]
    fn every_module_the_console_imports_is_served() {
        let served: Vec<&str> = PAGE.iter().map(|(path, ..)| *path).collect();
        let mut imports = 0;
        for (path, kind, file) in PAGE.iter().filter(|(_, kind, _)| *kind == JS) {
            let base = url::Url::parse(&format!("http://console{path}")).unwrap();
            for line in file
                .text()
                .lines()
                .filter(|l| l.contains(" from \".") && l.ends_with(".js\";"))
            {
                let from = line.split(" from \"").nth(1).unwrap();
                let wanted = base.join(from.split('"').next().unwrap()).unwrap();
                assert!(served.contains(&wanted.path()), "{path} ({kind}): {line}");
                imports += 1;
            }
        }
        assert!(imports > served.len(), "the imports were read: {imports}");
    }

    #[test]
    fn keeps_a_ring_of_recent_rows_newest_first() {
        let control = Control::default();
        for i in 0..510 {
            control.remember(json!({ "at": i }));
        }
        let state = || json!({});
        let context = Context {
            token: TOKEN,
            port: 1,
            host: "127.0.0.1:1",
            is_front: false,
            now_ms: 1,
            state: &state,
        };
        let mut cli = HeaderMap::new();
        cli.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap(),
        );
        let get = Method::GET;
        let log = body(control.handle(&ask(&get, "/__cdeck/api/log", Some("n=3"), &cli), &context));
        let ats: Vec<u64> = log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["at"].as_u64().unwrap())
            .collect();
        assert_eq!(ats, [509, 508, 507]);
        assert_eq!(control.recent.lock().unwrap().len(), 500);
    }
}
