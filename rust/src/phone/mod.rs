//! The deck in a pocket: a phone signs in once with a code, opens the page from its home screen,
//! and is told when a team needs you, also while the page is closed.
//!
//! | file | what is in it |
//! |---|---|
//! | [`devices`] | who is signed in to stay, and what each is told |
//! | [`notices`] | what is worth telling, read from the deck |
//! | [`turns`] | what each device is told of that now, and what waits |
//! | [`push`] | how it reaches a browser that is not open |
//! | [`rings`] | the same for a browser of the browser deck, which the whole fleet knows |
//!
//! A browser installs a page and lets it notify over `https` alone. The daemon speaks none: what
//! gives it an `https` address (Tailscale, a proxy of your own) is set up by `cdeck setup phone`.

pub mod devices;
pub mod notices;
pub mod push;
pub mod rings;
pub mod turns;

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use http::{Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::inbox::post::RoomId;
use crate::inbox::room::Room;
use crate::model::api::{ApiError, ErrorKind};
use crate::model::p256::Signer;
use crate::model::time::now_ms;
use crate::router::control::{Principal, cookies, page_id, send};
use crate::router::server::{Body, Router, json_body, said};
use devices::telling::Told;
use devices::{CODE_MS, Devices, Entered};
use notices::{Notice, Read, Talk};
use push::{Address, Fault};
use turns::Wish;

/// Changes come in bursts; the deck is read once after each.
const BURST: Duration = Duration::from_secs(2);
/// With nothing due, a change is what is waited for.
pub(crate) const LONG: Duration = Duration::from_hours(1);
/// The pauses before a push service that did not answer is asked again.
const AGAIN: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(60)];

fn now() -> u64 {
    now_ms().unsigned_abs()
}

fn kept(error: &std::io::Error) -> ApiError {
    ApiError::internal(format!("the devices could not be written: {error}"))
}

fn agent(request: &Request<Incoming>) -> String {
    request
        .headers()
        .get(http::header::USER_AGENT)
        .and_then(|agent| agent.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

fn with_cookies(mut answer: Response<Body>, entered: &Entered, is_secure: bool) -> Response<Body> {
    let site = if is_secure {
        "SameSite=Strict; Secure"
    } else {
        "SameSite=Strict"
    };
    cookies(
        answer.headers_mut(),
        (&entered.id, &entered.csrf),
        site,
        devices::STAYS_MS,
    );
    answer
}

/// `POST /__cdeck/app/enter {code}`: from a browser that is not signed in yet.
pub async fn enter(devices: &Devices, request: Request<Incoming>, origin: &str) -> Response<Body> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    if header("origin") != origin || !header("content-type").contains("application/json") {
        return send(
            StatusCode::FORBIDDEN,
            &json!({ "error": "a code is typed on this daemon's own page" }),
        );
    }
    let agent = agent(&request);
    let body = match json_body(request).await {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
    match devices.enter(code, &agent, now()) {
        Ok(Some(entered)) => {
            let answer = send(StatusCode::OK, &json!({ "entered": true }));
            with_cookies(answer, &entered, origin.starts_with("https:"))
        }
        Ok(None) => send(
            StatusCode::FORBIDDEN,
            &json!({ "error": "That code is not good, or no longer. `cdeck setup phone` shows a new one." }),
        ),
        Err(error) => said(Err(kept(&error))),
    }
}

/// What a page asks to be told.
#[derive(Deserialize)]
struct Wanted {
    #[serde(flatten)]
    at: Address,
    #[serde(flatten)]
    wish: Wish,
}

impl Wanted {
    fn read(body: Value) -> Result<(Address, Wish), ApiError> {
        let wanted: Self =
            serde_json::from_value(body).map_err(|e| ApiError::invalid(e.to_string()))?;
        let at = wanted.at.checked();
        let at = at.map_err(|fault| ApiError::invalid(fault.to_string()))?;
        if !wanted.wish.quiet.is_none_or(|quiet| quiet.is_right()) {
            return Err(ApiError::invalid("Those are no hours of a day."));
        }
        Ok((at, wanted.wish))
    }
}

/// One admitted call under `/__cdeck/api/devices`; `rest` is what follows it.
pub async fn answer(
    router: &Arc<Router>,
    who: &Principal,
    request: Request<Incoming>,
    rest: &str,
    is_secure: bool,
) -> Response<Body> {
    let devices = &router.control.devices;
    let me = page_id(request.headers()).and_then(|id| devices.known(id, now()));
    let me = me.map(|(name, _)| name);
    let is_cli = *who == Principal::Cli;
    let method = request.method().clone();
    let changed = |done: Result<Value, ApiError>| {
        if done.is_ok() {
            router.control.events.emit(json!({ "kind": "devices" }));
        }
        said(done)
    };
    match (&method, rest) {
        (&Method::GET, "") => said(listed(devices, me.as_deref())),
        (&Method::PUT, "notices") if !is_cli => {
            let agent = agent(&request);
            let wanted = match json_body(request).await {
                Ok(body) => body,
                Err(refused) => return refused,
            };
            let subscribed = match Wanted::read(wanted) {
                Ok(wanted) => subscribe(router, me, &agent, wanted).await,
                Err(error) => Err(error),
            };
            match subscribed {
                Ok(entered) => {
                    let answer = changed(Ok(json!({ "told": true })));
                    match entered {
                        Some(entered) => with_cookies(answer, &entered, is_secure),
                        None => answer,
                    }
                }
                Err(error) => said(Err(error)),
            }
        }
        (&Method::DELETE, "notices") => changed(match me {
            Some(me) => devices
                .tell_no_more(&me)
                .map(|_| json!({ "told": false }))
                .map_err(|e| kept(&e)),
            None => Err(ApiError::not_found("this browser is told nothing")),
        }),
        (&Method::PUT, "front") if is_cli => {
            let body = match json_body(request).await {
                Ok(body) => body,
                Err(refused) => return refused,
            };
            changed(set_front(devices, &body))
        }
        (&Method::POST, "code") if is_cli => said(
            devices
                .code(now())
                .map(|code| json!({ "code": code, "expiresInMs": CODE_MS }))
                .map_err(|e| kept(&e)),
        ),
        (&Method::PUT | &Method::POST, "front" | "code") => send(
            StatusCode::FORBIDDEN,
            &json!({ "error": "only the command line on this machine may do that" }),
        ),
        (&Method::DELETE, name) => {
            let name = crate::model::js::decode_uri_component(name);
            let name = Some(name.as_str()).filter(|name| !name.is_empty());
            changed(match devices.remove(name) {
                Ok(0) if name.is_some() => Err(ApiError::not_found("no device is called that")
                    .with_hint("`cdeck setup phone` lists them.")),
                Ok(gone) => Ok(json!({ "removed": gone })),
                Err(error) => Err(kept(&error)),
            })
        }
        _ => said(Err(ApiError::not_found("no such endpoint"))),
    }
}

/// The devices, and the key that a browser is to accept notices from.
fn listed(devices: &Devices, me: Option<&str>) -> Result<Value, ApiError> {
    let mut list = devices.list(me);
    let signer = devices.signer().map_err(|e| kept(&e))?;
    if let Some(list) = list.as_object_mut() {
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&signer.public);
        list.insert("key".to_owned(), key.into());
    }
    Ok(list)
}

/// An address with `https` and nothing after its name and port, or none at all.
fn set_front(devices: &Devices, body: &Value) -> Result<Value, ApiError> {
    let front = match body.get("front").and_then(Value::as_str) {
        None => None,
        Some(text) => {
            let url = url::Url::parse(text)
                .ok()
                .filter(|url| url.scheme() == "https" && url.host_str().is_some())
                .ok_or_else(|| {
                    ApiError::invalid("that is not an address that begins with https://")
                })?;
            Some(url.origin().ascii_serialization())
        }
    };
    devices.set_front(front.clone()).map_err(|e| kept(&e))?;
    Ok(json!({ "front": front }))
}

/// Whether a notice reaches `at`: a first one.
pub(crate) async fn greet(
    client: &reqwest::Client,
    signer: &Signer,
    at: &Address,
) -> Result<(), ApiError> {
    let hello = Notice {
        key: "hello".to_owned(),
        title: "cdeck".to_owned(),
        body: "You are told here when a team needs you.".to_owned(),
        to: "#sessions".to_owned(),
        room: String::new(),
        waits: true,
        came_ms: None,
    };
    push::send(client, signer, at, &hello)
        .await
        .map_err(|fault| ApiError::new(ErrorKind::Upstream, fault.to_string()))
}

async fn greet_from(router: &Router, at: &Address) -> Result<(), ApiError> {
    let signer = router.control.devices.signer().map_err(|e| kept(&e))?;
    greet(&router.client, &signer, at).await
}

/// Tell the page's browser from now on, once a first notice has reached it. A page that was only
/// opened by a link is signed in to stay with that: a notice that opens a page which asks for a
/// code would be of no use.
pub(crate) async fn subscribe(
    router: &Router,
    me: Option<String>,
    agent: &str,
    (at, wish): (Address, Wish),
) -> Result<Option<Entered>, ApiError> {
    let devices = &router.control.devices;
    if let Some(me) = me.as_deref().filter(|me| devices.is_reached(me, &at)) {
        // Only what it wants to hear of is new.
        devices.tell(me, Some(at), wish).map_err(|e| kept(&e))?;
        return Ok(None);
    }
    greet_from(router, &at).await?;
    let (entered, name) = if let Some(me) = me {
        (None, me)
    } else {
        let (entered, name) = devices.add(agent, now()).map_err(|e| kept(&e))?;
        (Some(entered), name)
    };
    devices.tell(&name, Some(at), wish).map_err(|e| kept(&e))?;
    Ok(entered)
}

/// Tell the devices what is worth telling, as long as the daemon runs. Without a device that wants
/// to be told, nothing is read.
pub async fn watch(router: Arc<Router>) {
    let devices = Arc::clone(&router.control.devices);
    loop {
        if devices.told_at().is_empty() {
            devices.changed.notified().await;
            continue;
        }
        let mut events = router.control.events.subscribe();
        while !devices.told_at().is_empty() {
            let next = round(&router, &devices, now_ms());
            tokio::select! {
                () = moved(&mut events) => {}
                () = tokio::time::sleep(next.unwrap_or(LONG)) => {}
                () = devices.changed.notified() => {}
            }
        }
    }
}

/// Until a team changed, and those that changed with it.
pub(crate) async fn moved(events: &mut tokio::sync::broadcast::Receiver<Value>) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match events.recv().await {
            Ok(event)
                if !event
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| matches!(kind, "session" | "machine")) => {}
            Ok(_) | Err(RecvError::Lagged(_)) => break,
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
    tokio::time::sleep(BURST).await;
    while !matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty
            | tokio::sync::broadcast::error::TryRecvError::Closed)
    ) {}
}

/// What is worth telling at a moment, and until when the person is taken to be at a screen.
pub struct Seen {
    pub(crate) read: Read,
    when: (i64, Option<i64>),
}

/// Read the deck once.
pub(crate) fn look(router: &Router, now: i64) -> Option<Seen> {
    let links = router.links.as_ref()?;
    let deck = links.machines();
    let chat = links.inbox();
    let talk = |session: &str| {
        let room = RoomId::from(session);
        let talk = chat.as_ref().and_then(|chat| chat.room(&room, talk_of));
        talk.unwrap_or_default()
    };
    Some(Seen {
        read: notices::read(&deck, &talk, now),
        when: (now, notices::at_a_screen(&deck, now)),
    })
}

/// Look once and tell what is new. How long until something more is due.
pub(crate) fn round(router: &Arc<Router>, devices: &Arc<Devices>, now: i64) -> Option<Duration> {
    let Seen { read, when } = look(router, now)?;
    let (new, next_ms) = match devices.turns(|wish, told| wish.turn(told, &read, when)) {
        Ok(turns) => turns,
        Err(error) => {
            tracing::warn!(%error, "what was told could not be written: nothing is told");
            (Vec::new(), None)
        }
    };
    for (to, notices) in new {
        for notice in notices {
            let (router, devices) = (Arc::clone(router), Arc::clone(devices));
            tokio::spawn(deliver(router, devices, to.clone(), notice));
        }
    }
    let next = [read.next_ms, next_ms].into_iter().flatten().min();
    next.map(wait)
}

fn talk_of(room: &Room) -> Talk {
    Talk {
        seen_ms: i64::try_from(room.seen_ms()).unwrap_or_default(),
        loud: room.kept().loud,
    }
}

pub(crate) fn wait(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0).unsigned_abs())
}

/// Have `notice` brought to `at`; a push service that did not answer is asked again.
pub(crate) async fn carries(
    client: &reqwest::Client,
    signer: &Signer,
    at: &Address,
    notice: &Notice,
) -> Result<(), Fault> {
    let mut pauses = AGAIN.iter();
    loop {
        match (push::send(client, signer, at, notice).await, pauses.next()) {
            (Err(Fault::Later(_)), Some(pause)) => tokio::time::sleep(*pause).await,
            (went, _) => {
                if let Err(why) = &went {
                    tracing::warn!(%why, "a notice did not arrive");
                }
                return went;
            }
        }
    }
}

async fn deliver(router: Arc<Router>, devices: Arc<Devices>, to: Told, notice: Notice) {
    let went = match devices.signer() {
        Ok(signer) => carries(&router.client, &signer, &to.at, &notice).await,
        Err(error) => Err(Fault::Later(error.to_string())),
    };
    if went == Err(Fault::Gone)
        && let Err(error) = devices.tell_no_more(&to.name)
    {
        tracing::warn!(%error, "a device could not be written");
    }
    devices.arrived(&to.name, went.map_err(|why| why.to_string()));
}
