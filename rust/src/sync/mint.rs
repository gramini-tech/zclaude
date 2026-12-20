//! Minting new Claude logins in this machine's browsers, a batch at once
//! (src/sync/remote-login.js `mintLogins`).
//!
//! One local page lists every account with its own link: each link is opened in
//! the browser profile where that account is signed in, and goes on to Claude's
//! consent (Claude Code's public OAuth client, PKCE). Claude hands the answer back
//! to `http://localhost:<port>/callback`; a browser on another device cannot reach
//! that, so the server listens on the network as well, and an attempt opened from
//! another device asks Claude to show the code instead, which is pasted into the
//! row. Either way the code is exchanged and checked before anything is kept, and
//! a consent made as another account is answered with the way to try again while
//! the rest of the batch goes on.
//!
//! Needs a live Claude account to verify end to end: the tests drive the page's
//! routes and the exchange against a fake token endpoint.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::model::registry::Binding;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::model::time::now_ms;
use crate::sync::crypto::random_bytes;
use crate::sync::error::{Result, SyncError};
use crate::sync::mint_pages::{PageRow, batch_page, escape, notice, result_page, state_json};
use crate::sync::remote_login::{Owner, OwnerError, check_owner, login_blob};

const AUTHORIZE_URL: &str = "https://claude.com/cai/oauth/authorize";
/// Where Claude's consent sends a browser that cannot reach this machine's localhost: a page showing the code to paste.
pub const PASTE_REDIRECT: &str = "https://platform.claude.com/oauth/code/callback";
const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const BETA_HEADER: &str = "oauth-2025-04-20";
/// What Claude Code asks for when it signs in.
pub const SCOPES: [&str; 7] = [
    "user:profile",
    "user:inference",
    "user:sessions:claude_code",
    "user:mcp_servers",
    "user:file_upload",
    "user:plugins",
    "user:privacy_consents:write",
];
/// How long a sign-in waits with nobody on its pages; any visit starts the wait again.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// At most this much of a pasted code is read.
const PASTE_LIMIT: usize = 4096;

/// An account to sign in.
pub struct MintAccount {
    pub name: String,
    pub email: Option<String>,
    pub organization: Option<String>,
    /// What the login must be the account of.
    pub binding: Option<Binding>,
}

/// A login minted for one account.
#[derive(Debug, Clone)]
pub struct Minted {
    pub blob: Value,
    pub owner: Owner,
}

/// What the person and the caller are told as the batch goes.
#[allow(clippy::type_complexity)]
pub struct MintUx<'a> {
    /// The batch page, each account's link, and the network addresses the page is served at.
    pub on_page: &'a (dyn Fn(&str, &[(String, String)], &[String]) + Sync),
    /// Each login as it arrives (to seal and send it at once); an error leaves the row to try again.
    pub on_settled: &'a (dyn Fn(&str, &Minted) -> Result<()> + Sync),
    pub on_wrong: &'a (dyn Fn(&str, &str) + Sync),
    pub timeout: Duration,
    /// How long the page stays up after the batch ends, so its last poll sees `finished`.
    pub linger: Duration,
    /// Where the token endpoint and profile are (tests); the real ones when `None`.
    pub endpoints: Option<Endpoints>,
}

#[derive(Debug, Clone)]
pub struct Endpoints {
    pub token: String,
    pub profile: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Waiting,
    Done,
    Wrong,
    Failed,
}

impl Status {
    const fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Wrong => "wrong",
            Self::Failed => "failed",
        }
    }
}

struct Row {
    id: String,
    account: MintAccount,
    status: Status,
    detail: Option<String>,
}

#[derive(Clone)]
struct Attempt {
    id: String,
    state: String,
    verifier: String,
    redirect: String,
}

struct Inner {
    rows: Vec<Row>,
    attempts: HashMap<String, Attempt>,
    /// The newest paste attempt per account, for a code pasted without its `#state`.
    pasting: HashMap<String, Attempt>,
    over: bool,
    deadline: Instant,
}

struct Shared<'a> {
    inner: Mutex<Inner>,
    ended: Condvar,
    key: String,
    port: u16,
    machine: String,
    ux: &'a MintUx<'a>,
    own: Vec<String>,
    http: reqwest::blocking::Client,
}

struct Response {
    status: u16,
    kind: &'static str,
    body: String,
    location: Option<String>,
}

impl Response {
    fn html(status: u16, body: String) -> Self {
        Self {
            status,
            kind: "text/html; charset=utf-8",
            body,
            location: None,
        }
    }

    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            kind: "application/json",
            body: value.to_string(),
            location: None,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            kind: "text/plain",
            body: String::new(),
            location: None,
        }
    }
}

/// Mint a login for each account; the reason for each that did not come.
pub fn mint_logins(
    accounts: Vec<MintAccount>,
    machine: &str,
    own_addresses: Vec<String>,
    lan_hosts: &[String],
    ux: &MintUx<'_>,
) -> Result<Vec<(String, Option<String>)>> {
    let listener = TcpListener::bind(("0.0.0.0", 0))
        .map_err(|e| SyncError::local(format!("could not open the sign-in page: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| SyncError::local(e.to_string()))?
        .port();
    let key = URL_SAFE_NO_PAD.encode(random_bytes::<12>()?);
    let rows = accounts
        .into_iter()
        .enumerate()
        .map(|(i, account)| Row {
            id: (i + 1).to_string(),
            account,
            status: Status::Waiting,
            detail: None,
        })
        .collect();
    let shared = Shared::new(rows, machine, port, key, ux, own_addresses)?;
    let page = format!("http://localhost:{port}/{}/", shared.key);
    let links: Vec<(String, String)> = shared
        .lock()
        .rows
        .iter()
        .map(|r| (r.account.name.clone(), format!("{page}a/{}", r.id)))
        .collect();
    let lan: Vec<String> = lan_hosts
        .iter()
        .map(|h| format!("http://{h}:{port}/{}/", shared.key))
        .collect();
    (ux.on_page)(&page, &links, &lan);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| accept_loop(&listener, &shared, &stop, scope));
        shared.wait_until_over();
        // Let the list's last poll see `finished` before the port goes away.
        std::thread::sleep(ux.linger);
        stop.store(true, Ordering::Relaxed);
    });
    let inner = shared.lock();
    Ok(inner
        .rows
        .iter()
        .map(|r| {
            let why = (r.status != Status::Done).then(|| {
                r.detail.clone().unwrap_or_else(|| match r.status {
                    Status::Waiting => "not signed in before the batch ended".to_owned(),
                    other => other.word().to_owned(),
                })
            });
            (r.account.name.clone(), why)
        })
        .collect())
}

impl<'a> Shared<'a> {
    fn new(
        rows: Vec<Row>,
        machine: &str,
        port: u16,
        key: String,
        ux: &'a MintUx<'a>,
        own: Vec<String>,
    ) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| SyncError::local(e.to_string()))?;
        Ok(Self {
            inner: Mutex::new(Inner {
                rows,
                attempts: HashMap::new(),
                pasting: HashMap::new(),
                over: false,
                deadline: Instant::now() + ux.timeout,
            }),
            ended: Condvar::new(),
            key,
            port,
            machine: machine.to_owned(),
            ux,
            own,
            http,
        })
    }
}

impl Shared<'_> {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn end(&self) {
        self.lock().over = true;
        self.ended.notify_all();
    }

    fn arm(&self) {
        self.lock().deadline = Instant::now() + self.ux.timeout;
    }

    fn wait_until_over(&self) {
        let mut inner = self.lock();
        while !inner.over {
            let now = Instant::now();
            if now >= inner.deadline {
                inner.over = true;
                break;
            }
            let wait = inner.deadline - now;
            inner = self
                .ended
                .wait_timeout(inner, wait.min(Duration::from_millis(500)))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn token_url(&self) -> &str {
        self.ux
            .endpoints
            .as_ref()
            .map_or(TOKEN_URL, |e| e.token.as_str())
    }

    fn profile_url(&self) -> &str {
        self.ux
            .endpoints
            .as_ref()
            .map_or(PROFILE_URL, |e| e.profile.as_str())
    }

    fn here(&self, peer: &str) -> bool {
        peer == "127.0.0.1" || peer == "::1" || self.own.iter().any(|a| a == peer)
    }

    fn row_view(&self, id: &str) -> Option<(String, Option<String>, Option<String>)> {
        self.lock().rows.iter().find(|r| r.id == id).map(|r| {
            (
                r.account.name.clone(),
                r.account.email.clone(),
                r.account.organization.clone(),
            )
        })
    }

    fn page_row<R>(&self, id: &str, show: impl FnOnce(&PageRow<'_>) -> R) -> Option<R> {
        let (name, email, organization) = self.row_view(id)?;
        Some(show(&PageRow {
            id,
            name: &name,
            email: email.as_deref(),
            organization: organization.as_deref(),
        }))
    }
}

fn accept_loop<'s>(
    listener: &TcpListener,
    shared: &'s Shared<'s>,
    stop: &'s AtomicBool,
    scope: &'s std::thread::Scope<'s, '_>,
) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                scope.spawn(move || {
                    let _ = serve_connection(&stream, &peer.ip().to_string(), shared);
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    host: Option<String>,
    body: String,
}

fn serve_connection(stream: &TcpStream, peer: &str, shared: &Shared<'_>) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let request = read_request(stream)?;
    let response = handle(&request, peer, shared);
    let mut out = format!(
        "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n",
        response.status,
        response.kind,
        response.body.len()
    );
    if let Some(location) = &response.location {
        let _ = write!(out, "location: {location}\r\n");
    }
    out.push_str("\r\n");
    out.push_str(&response.body);
    (&mut &*stream).write_all(out.as_bytes())
}

fn read_request(stream: &TcpStream) -> std::io::Result<Request> {
    let mut reader = BufReader::new(stream.take(16 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    let (mut host, mut length) = (None, 0_usize);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "host" => host = Some(value.trim().to_owned()),
                "content-length" => length = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length.min(PASTE_LIMIT + 1)];
    reader.read_exact(&mut body).ok();
    let url = url::Url::parse(&format!("http://localhost{target}"));
    Ok(Request {
        method,
        path: url
            .as_ref()
            .map(|u| u.path().to_owned())
            .unwrap_or_default(),
        query: url
            .map(|u| {
                u.query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect()
            })
            .unwrap_or_default(),
        host,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn handle(request: &Request, peer: &str, shared: &Shared<'_>) -> Response {
    if request.path == "/callback" {
        return answer(request, shared);
    }
    let root = format!("/{}/", shared.key);
    let Some(rest) = request.path.strip_prefix(&root) else {
        return Response::empty(404);
    };
    let mut parts = rest.splitn(2, '/');
    let (what, id) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let known = shared.row_view(id).is_some();
    match (request.method.as_str(), what) {
        ("GET", "") => {
            shared.arm();
            let base = request.host.as_ref().map_or_else(
                || format!("http://localhost:{}/{}/", shared.port, shared.key),
                |h| format!("http://{h}{root}"),
            );
            Response::html(200, batch(shared, &base))
        }
        (_, "state") => Response::json(200, &state(shared)),
        ("POST", "finish") => {
            shared.end();
            Response::empty(204)
        }
        (_, "a") if known => {
            shared.arm();
            // A browser on another device cannot be handed Claude's answer at this machine's localhost.
            begin(shared, id, !shared.here(peer))
        }
        ("POST", "code") if known => {
            shared.arm();
            pasted(shared, id, &request.body)
        }
        _ => Response::empty(404),
    }
}

fn batch(shared: &Shared<'_>, base: &str) -> String {
    let inner = shared.lock();
    let rows: Vec<PageRow<'_>> = inner
        .rows
        .iter()
        .map(|r| PageRow {
            id: &r.id,
            name: &r.account.name,
            email: r.account.email.as_deref(),
            organization: r.account.organization.as_deref(),
        })
        .collect();
    batch_page(&rows, &shared.machine, base)
}

fn state(shared: &Shared<'_>) -> Value {
    let inner = shared.lock();
    let accounts: Vec<Value> = inner
        .rows
        .iter()
        .map(|r| json!({ "id": r.id, "name": r.account.name, "status": r.status.word(), "detail": r.detail }))
        .collect();
    state_json(&shared.machine, inner.over, &accounts)
}

fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0_u8; bytes];
    let _ = getrandom::fill(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

/// `/a/<id>`: one attempt, and the browser sent on to Claude's consent.
fn begin(shared: &Shared<'_>, id: &str, paste: bool) -> Response {
    let local = format!("http://localhost:{}/{}/", shared.port, shared.key);
    let mut inner = shared.lock();
    let Some(row) = inner.rows.iter().find(|r| r.id == id) else {
        return Response::empty(404);
    };
    if row.status == Status::Done {
        let page = Shared::page_row_locked(row, |r| result_page("done", r, None, &local, ""));
        return Response::html(200, page);
    }
    if inner.over {
        return Response::html(
            200,
            notice(
                "This sign-in has finished",
                "<p>Run <code>zclaude sync login</code> again for what is left.</p>",
                "",
                "",
            ),
        );
    }
    let verifier = random_token(32);
    let attempt = Attempt {
        id: id.to_owned(),
        state: random_token(24),
        verifier: verifier.clone(),
        redirect: if paste {
            PASTE_REDIRECT.to_owned()
        } else {
            format!("http://localhost:{}/callback", shared.port)
        },
    };
    let email = inner
        .rows
        .iter()
        .find(|r| r.id == id)
        .and_then(|r| r.account.email.clone());
    inner
        .attempts
        .insert(attempt.state.clone(), attempt.clone());
    if paste {
        inner.pasting.insert(id.to_owned(), attempt.clone());
    }
    drop(inner);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let Ok(mut url) = url::Url::parse(AUTHORIZE_URL) else {
        return Response::empty(500);
    };
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("code", "true")
            .append_pair("client_id", OAUTH_CLIENT_ID)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &attempt.redirect)
            .append_pair("scope", &SCOPES.join(" "))
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &attempt.state);
        if let Some(email) = &email {
            query.append_pair("login_hint", email);
        }
    }
    Response {
        status: 302,
        kind: "text/plain",
        body: String::new(),
        location: Some(url.into()),
    }
}

/// `/callback`: the answer Claude handed back to this machine's localhost.
fn answer(request: &Request, shared: &Shared<'_>) -> Response {
    let get = |n: &str| {
        request
            .query
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    let attempt = {
        let mut inner = shared.lock();
        inner.attempts.remove(get("state").unwrap_or_default())
    };
    let Some(attempt) = attempt else {
        return Response::html(
            400,
            notice(
                "Not signed in",
                "<p>This page was not an answer zclaude asked for.</p>",
                "bad",
                "",
            ),
        );
    };
    let link = format!(
        "http://localhost:{}/{}/a/{}",
        shared.port, shared.key, attempt.id
    );
    let (error, code) = (get("error"), get("code").filter(|c| !c.is_empty()));
    let Some(code) = code.filter(|_| error.is_none()) else {
        let why = format!("Claude answered: {}.", error.unwrap_or("no code"));
        shared.mark(
            &attempt.id,
            Status::Failed,
            Some(format!(
                "Claude answered {}",
                error.unwrap_or("with no code")
            )),
        );
        return Response::html(
            200,
            shared
                .page_row(&attempt.id, |r| result_page("failed", r, None, &link, &why))
                .unwrap_or_default(),
        );
    };
    let outcome = shared.conclude(&attempt, code);
    Response::html(200, shared.outcome_page(&attempt.id, &outcome, &link))
}

/// `/code/<id>`: a code Claude showed on another machine, as `code#state` or bare.
fn pasted(shared: &Shared<'_>, id: &str, body: &str) -> Response {
    let text = body.trim();
    if text.len() > PASTE_LIMIT {
        return Response::json(409, &json!({ "detail": "too long" }));
    }
    let (code, state) = text.split_once('#').unwrap_or((text, ""));
    let attempt = {
        let mut inner = shared.lock();
        let found = inner
            .attempts
            .get(state)
            .cloned()
            .filter(|_| !state.is_empty())
            .or_else(|| inner.pasting.get(id).cloned())
            .filter(|a| a.id == id && a.redirect == PASTE_REDIRECT);
        if let Some(a) = &found {
            inner.attempts.remove(&a.state);
            inner.pasting.remove(id);
        }
        found
    };
    let Some(attempt) = attempt.filter(|_| !code.is_empty()) else {
        let status = shared.row_status(id);
        return Response::json(
            409,
            &json!({ "status": status, "detail": "open this account's link first, then paste the code it shows" }),
        );
    };
    shared.conclude(&attempt, code);
    Response::json(
        200,
        &json!({ "status": shared.row_status(id), "detail": shared.row_detail(id) }),
    )
}

enum Concluded {
    Done,
    Wrong(Owner),
    Failed(String),
}

impl Shared<'_> {
    fn page_row_locked<R>(row: &Row, show: impl FnOnce(&PageRow<'_>) -> R) -> R {
        show(&PageRow {
            id: &row.id,
            name: &row.account.name,
            email: row.account.email.as_deref(),
            organization: row.account.organization.as_deref(),
        })
    }

    fn mark(&self, id: &str, status: Status, detail: Option<String>) {
        if let Some(row) = self.lock().rows.iter_mut().find(|r| r.id == id) {
            row.status = status;
            row.detail = detail;
        }
    }

    fn row_status(&self, id: &str) -> &'static str {
        self.lock()
            .rows
            .iter()
            .find(|r| r.id == id)
            .map_or("waiting", |r| r.status.word())
    }

    fn row_detail(&self, id: &str) -> Option<String> {
        self.lock()
            .rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.detail.clone())
    }

    fn outcome_page(&self, id: &str, outcome: &Concluded, link: &str) -> String {
        self.page_row(id, |row| match outcome {
            Concluded::Done => result_page("done", row, None, link, ""),
            Concluded::Wrong(got) => result_page(
                "wrong",
                row,
                Some((
                    got.email.as_deref().unwrap_or_default(),
                    got.organization.as_deref().unwrap_or_default(),
                )),
                link,
                "",
            ),
            Concluded::Failed(why) => result_page("failed", row, None, link, &format!("{why}.")),
        })
        .unwrap_or_else(|| escape(""))
    }

    /// Claude's code for one attempt, exchanged and checked; the account's status follows.
    fn conclude(&self, attempt: &Attempt, code: &str) -> Concluded {
        let Some((name, binding)) = self
            .lock()
            .rows
            .iter()
            .find(|r| r.id == attempt.id)
            .map(|r| (r.account.name.clone(), r.account.binding.clone()))
        else {
            return Concluded::Failed("no such account".into());
        };
        match self.settle(attempt, code, &name, binding.as_ref()) {
            Ok(Settled::Minted(minted)) => {
                // Sealed and sent before the row says so: a send that fails leaves it to try again.
                if let Err(error) = (self.ux.on_settled)(&name, &minted) {
                    let why = error.to_string();
                    self.mark(&attempt.id, Status::Failed, Some(why.clone()));
                    return Concluded::Failed(why);
                }
                self.mark(&attempt.id, Status::Done, None);
                if self.lock().rows.iter().all(|r| r.status == Status::Done) {
                    self.end();
                }
                Concluded::Done
            }
            Ok(Settled::Wrong(owner)) => {
                let who = crate::sync::mint_pages::named(
                    owner.email.as_deref(),
                    owner.organization.as_deref(),
                );
                let detail = format!(
                    "that was {}",
                    if who.is_empty() {
                        "another account"
                    } else {
                        &who
                    }
                );
                self.mark(&attempt.id, Status::Wrong, Some(detail.clone()));
                (self.ux.on_wrong)(&name, &detail);
                Concluded::Wrong(owner)
            }
            Err(error) => {
                let why = error.to_string();
                self.mark(&attempt.id, Status::Failed, Some(why.clone()));
                Concluded::Failed(why)
            }
        }
    }

    fn settle(
        &self,
        attempt: &Attempt,
        code: &str,
        name: &str,
        binding: Option<&Binding>,
    ) -> Result<Settled> {
        let grant = self.exchange(attempt, code)?;
        let text = |n: &str| grant.get(n).and_then(Value::as_str);
        let (Some(access), Some(refresh)) = (text("access_token"), text("refresh_token")) else {
            return Err(SyncError::local(
                "Claude would not exchange the sign-in for a login",
            ));
        };
        let profile = self.profile_of(access)?;
        let at = |p: &str| {
            profile
                .pointer(p)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let owner = Owner {
            account_uuid: at("/account/uuid").unwrap_or_default(),
            organization_uuid: at("/organization/uuid").unwrap_or_default(),
            email: at("/account/email"),
            organization: at("/organization/name"),
        };
        match check_owner(&owner, name, binding) {
            Ok(()) => {}
            // Dropped unused: its refresh token is never spent, so it holds nothing anyone can use.
            Err(OwnerError::Wrong { .. }) => {
                tracing::info!(profile = name, got = %owner.account_uuid, "consent made as another account; waiting for the right one");
                return Ok(Settled::Wrong(owner));
            }
            Err(other) => return Err(SyncError::local(other.to_string())),
        }
        let lifetime = grant
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0)
            .unwrap_or(3600);
        let scopes: Vec<String> = text("scope").map_or_else(
            || SCOPES.iter().map(|s| (*s).to_owned()).collect(),
            |s| {
                s.split(' ')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect()
            },
        );
        let blob = login_blob(
            access,
            refresh,
            now_ms() + lifetime * 1000,
            &scopes,
            subscription_of(&profile),
            profile
                .pointer("/organization/rate_limit_tier")
                .and_then(Value::as_str),
        );
        tracing::info!(account = %owner.account_uuid, org = %owner.organization_uuid, "login minted for another machine");
        Ok(Settled::Minted(Minted { blob, owner }))
    }

    fn exchange(&self, attempt: &Attempt, code: &str) -> Result<Value> {
        let response = self
            .http
            .post(self.token_url())
            .json(&json!({
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": attempt.redirect,
                "client_id": OAUTH_CLIENT_ID,
                "code_verifier": attempt.verifier,
                "state": attempt.state,
            }))
            .send()
            .map_err(|e| SyncError::local(format!("Claude did not answer: {e}")))?;
        let status = response.status();
        let body: Value = response.json().unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(SyncError::local(format!(
                "Claude would not exchange the sign-in for a login (HTTP {})",
                status.as_u16()
            )));
        }
        Ok(body)
    }

    /// Whose an access token is.
    fn profile_of(&self, access: &str) -> Result<Value> {
        let response = self
            .http
            .get(self.profile_url())
            .bearer_auth(access)
            .header("anthropic-beta", BETA_HEADER)
            .timeout(Duration::from_secs(10))
            .send()
            .map_err(|e| SyncError::local(format!("Anthropic did not answer: {e}")))?;
        if !response.status().is_success() {
            return Err(SyncError::local(format!(
                "Anthropic would not say whose the new login is (HTTP {})",
                response.status().as_u16()
            )));
        }
        Ok(response.json().unwrap_or(Value::Null))
    }
}

enum Settled {
    Minted(Minted),
    Wrong(Owner),
}

/// Claude Code's subscription type for a profile answer: what the credential blob it writes carries.
fn subscription_of(profile: &Value) -> Option<&'static str> {
    let kind = profile
        .pointer("/organization/organization_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let flag = |p: &str| profile.pointer(p).and_then(Value::as_bool) == Some(true);
    if kind.contains("enterprise") {
        Some("enterprise")
    } else if kind.contains("team") {
        Some("team")
    } else if flag("/account/has_claude_max") {
        Some("max")
    } else if flag("/account/has_claude_pro") {
        Some("pro")
    } else {
        None
    }
}

#[cfg(test)]
mod mint_tests;
