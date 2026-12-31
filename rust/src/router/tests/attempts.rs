//! The attempt loop end to end on scratch ports: a fake Anthropic that
//! answers by login (a spent quota, a burst, a refused token), and the router
//! rotating, pacing or surfacing as Node's does.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use crate::model::testkit::web_client;
use crate::model::tiers::Tier;
use crate::router::attempt::Logins;
use crate::router::listen;
use crate::router::select::{Account, LocalServer, Snapshot};
use crate::router::server::{self, Router};
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

pub(super) const OK_STREAM: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-5\",\"usage\":{\"input_tokens\":1}}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// What the fake says to a login on its nth request (0-based).
pub(super) type Script = fn(&str, usize) -> (u16, Vec<(&'static str, &'static str)>, &'static str);

pub(super) async fn fake(script: Script) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let log = Arc::clone(&log);
                    async move {
                        let auth = request
                            .headers()
                            .get("authorization")
                            .map(|v| v.to_str().unwrap().to_owned())
                            .unwrap_or_default();
                        let nth = {
                            let mut log = log.lock().unwrap();
                            log.push(auth.clone());
                            log.iter().filter(|a| **a == auth).count() - 1
                        };
                        let (status, headers, body) = script(&auth, nth);
                        let mut reply = Response::builder().status(status);
                        for (k, v) in headers {
                            reply = reply.header(k, v);
                        }
                        Ok::<_, Infallible>(
                            reply
                                .body(Full::new(Bytes::from_static(body.as_bytes())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (base, seen)
}

pub(super) struct Fixed;

impl Logins for Fixed {
    fn token(&self, profile: &str) -> Result<String, String> {
        Ok(format!("oat-{profile}"))
    }

    fn refuse(&self, _: &str) {}
    fn renewing(&self) -> bool {
        false
    }
}

async fn router_with(base: &str, home: &std::path::Path) -> String {
    let mut router = Router::new("zcr_test-token-0123456789abcdef".into(), base);
    router.home = Some(home.to_owned());
    router.logins = Arc::new(Fixed);
    router.routing.lock().unwrap().snapshot = Snapshot {
        accounts: vec![
            Account {
                name: "gramini".into(),
                provider: crate::providers::ProviderId::Anthropic,
                eligible: vec![crate::model::tiers::Tier::T2],
            },
            Account {
                name: "roomy".into(),
                provider: crate::providers::ProviderId::Anthropic,
                eligible: vec![crate::model::tiers::Tier::T2],
            },
        ],
        ..Snapshot::default()
    };
    let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::new(router)));
    url
}

async fn send(router: &str) -> reqwest::Response {
    to(router).send().await.unwrap()
}

fn to(router: &str) -> reqwest::RequestBuilder {
    web_client()
        .post(format!("{router}/v1/messages"))
        .header("authorization", "Bearer client")
        .header("x-cdeck-token", "zcr_test-token-0123456789abcdef")
        .header("x-cdeck-profile", "gramini")
        .header("x-cdeck-session", "ours")
        .body(r#"{"model":"claude-opus-5","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
}

#[tokio::test]
async fn moves_a_spent_session_to_the_account_with_room_on_that_accounts_login() {
    let (base, seen) = fake(|auth, _| match auth {
        "Bearer client" => (
            429,
            vec![
                ("content-type", "application/json"),
                ("anthropic-ratelimit-unified-5h-status", "exhausted"),
                ("anthropic-ratelimit-unified-5h-reset", "4102444800"),
            ],
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"limit"}}"#,
        ),
        _ => (200, vec![("content-type", "text/event-stream")], OK_STREAM),
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let router = router_with(&base, home.path()).await;
    let reply = send(&router).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["x-cdeck-target"], "any/roomy");
    assert_eq!(reply.headers()["x-cdeck-attempt"], "2");
    assert_eq!(reply.text().await.unwrap(), OK_STREAM);
    assert_eq!(
        *seen.lock().unwrap(),
        ["Bearer client", "Bearer oat-roomy"],
        "the spent login once, then roomy's own"
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let row = &crate::router::ledger::newest_first(home.path())
        .next()
        .unwrap();
    assert_eq!(
        (
            row["via"].as_str(),
            row["kind"].as_str(),
            row["account"].as_str()
        ),
        (Some("roomy"), Some("anthropic"), Some("roomy"))
    );
    assert_eq!(row["attempts"], 2);
    // The session's profile now sits out: the next turn goes straight to roomy.
    let again = send(&router).await;
    assert_eq!(again.headers()["x-cdeck-target"], "any/roomy");
}

#[tokio::test]
async fn paces_a_burst_on_the_same_login() {
    let (base, seen) = fake(|_, nth| {
        if nth == 0 {
            (
                429,
                vec![("content-type", "application/json"), ("retry-after", "0")],
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow"}}"#,
            )
        } else {
            (200, vec![("content-type", "text/event-stream")], OK_STREAM)
        }
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let router = router_with(&base, home.path()).await;
    let reply = send(&router).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.headers()["x-cdeck-target"],
        "session/own login",
        "no rotation: the cache stays warm"
    );
    assert_eq!(*seen.lock().unwrap(), ["Bearer client", "Bearer client"]);
}

#[tokio::test]
async fn hands_a_refused_session_login_back_to_the_client_untouched() {
    let (base, seen) = fake(|_, _| {
        (
            401,
            vec![("content-type", "application/json")],
            r#"{"type":"error","error":{"type":"authentication_error","message":"bad token"}}"#,
        )
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let router = router_with(&base, home.path()).await;
    let reply = send(&router).await;
    assert_eq!(reply.status(), 401);
    assert!(reply.text().await.unwrap().contains("bad token"));
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "a session's own login is never retried"
    );
}

/// A profile's stored login as the renewal leaves it: `stored` is what a read finds,
/// `cached` what the daemon's last pass kept, and `renewing` whether the lock is held.
struct Renewable {
    stored: Mutex<&'static str>,
    refused: Mutex<Vec<String>>,
    renewing: std::sync::atomic::AtomicBool,
}

impl Renewable {
    fn new(stored: &'static str, renewing: bool) -> Arc<Self> {
        Arc::new(Self {
            stored: Mutex::new(stored),
            refused: Mutex::default(),
            renewing: renewing.into(),
        })
    }
}

impl Logins for Renewable {
    fn token(&self, _: &str) -> Result<String, String> {
        let cached = "old".to_owned();
        if self.refused.lock().unwrap().contains(&cached) {
            return Ok((*self.stored.lock().unwrap()).to_owned());
        }
        Ok(cached)
    }
    fn refuse(&self, token: &str) {
        self.refused.lock().unwrap().push(token.to_owned());
    }
    fn renewing(&self) -> bool {
        self.renewing.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// One account with room, `roomy`, on `logins`; the session's own has none.
async fn only_roomy(base: &str, logins: Arc<dyn Logins>) -> (String, Arc<Router>) {
    only_roomy_at(None, base, logins).await
}

async fn only_roomy_at(
    home: Option<&std::path::Path>,
    base: &str,
    logins: Arc<dyn Logins>,
) -> (String, Arc<Router>) {
    let mut router = Router::new("zcr_test-token-0123456789abcdef".into(), base);
    router.home = home.map(ToOwned::to_owned);
    router.logins = logins;
    router.routing.lock().unwrap().snapshot = Snapshot {
        accounts: vec![
            Account {
                name: "gramini".into(),
                provider: crate::providers::ProviderId::Anthropic,
                eligible: vec![],
            },
            Account {
                name: "roomy".into(),
                provider: crate::providers::ProviderId::Anthropic,
                eligible: vec![crate::model::tiers::Tier::T2],
            },
        ],
        ..Snapshot::default()
    };
    let router = Arc::new(router);
    let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::clone(&router)));
    (url, router)
}

/// Anthropic after a renewal: the old token is revoked, the new one answers.
fn revoked(auth: &str, _: usize) -> (u16, Vec<(&'static str, &'static str)>, &'static str) {
    if auth == "Bearer new" {
        (200, vec![("content-type", "text/event-stream")], OK_STREAM)
    } else {
        (
            401,
            vec![("content-type", "application/json")],
            r#"{"type":"error","error":{"type":"authentication_error","message":"OAuth access token has been revoked."}}"#,
        )
    }
}

#[tokio::test]
async fn a_token_renewed_behind_the_cache_is_read_again_and_the_account_keeps_working() {
    let (base, seen) = fake(revoked).await;
    let (url, router) = only_roomy(&base, Renewable::new("new", false)).await;
    let reply = send(&url).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(*seen.lock().unwrap(), ["Bearer old", "Bearer new"]);
    let sitting = router.routing.lock().unwrap().penalties.sitting_out(0);
    assert!(sitting.is_empty(), "nobody sits out: {sitting:?}");
}

#[tokio::test]
async fn a_401_in_the_middle_of_a_renewal_waits_for_the_new_token() {
    let (base, seen) = fake(revoked).await;
    let logins = Renewable::new("old", true);
    let (url, router) = only_roomy(&base, Arc::<Renewable>::clone(&logins)).await;
    tokio::spawn(async move {
        // Longer than a store nobody announced is waited for, as a slow renewal is.
        tokio::time::sleep(std::time::Duration::from_millis(1_600)).await;
        *logins.stored.lock().unwrap() = "new";
        logins
            .renewing
            .store(false, std::sync::atomic::Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let reply = send(&url).await;
    assert_eq!(reply.status(), 200);
    let waited = started.elapsed().as_secs();
    assert!(waited < 10, "for the token, not a sit-out: {waited} s");
    assert_eq!(*seen.lock().unwrap(), ["Bearer old", "Bearer new"]);
    let sitting = router.routing.lock().unwrap().penalties.sitting_out(0);
    assert!(sitting.is_empty(), "nobody sits out: {sitting:?}");
}

#[tokio::test]
async fn a_login_with_no_newer_token_sits_out_briefly_and_the_client_is_told_who_and_why() {
    let (base, seen) = fake(revoked).await;
    let (url, router) = only_roomy(&base, Renewable::new("old", false)).await;
    router.routing.lock().unwrap().table.hold_enabled = false;
    let reply = send(&url).await;
    assert_eq!(reply.status(), 503);
    assert_eq!(seen.lock().unwrap().len(), 1, "a dead token is not resent");
    let now = crate::model::time::now_ms().unsigned_abs();
    let sitting = router.routing.lock().unwrap().penalties.sitting_out(now);
    let (name, class, until, _) = &sitting[0];
    assert_eq!((name.as_str(), class), ("roomy", &None));
    assert!(*until - now <= 30_000, "not minutes for one refusal");
    let next = send(&url).await;
    assert_eq!(next.status(), 503);
    let again = next.headers().get("x-cdeck-again").unwrap();
    let again: u64 = again.to_str().unwrap().parse().unwrap();
    let wait = again - now;
    assert!((60_000..90_000).contains(&wait), "in {wait} ms");
    let text = next.text().await.unwrap();
    assert!(
        text.contains("roomy sits out for 1 min: its login was refused"),
        "{text}"
    );
}

fn sit_out(router: &Router, name: &str, for_ms: u64) {
    let now = crate::model::time::now_ms().unsigned_abs();
    router.routing.lock().unwrap().penalties.penalise(
        name,
        Some(for_ms),
        "throttled",
        now,
        None,
        None,
    );
}

#[tokio::test]
async fn a_request_waits_out_a_sit_out_that_ends_soon() {
    let (base, _) = fake(revoked).await;
    let (url, router) = only_roomy(&base, Renewable::new("new", false)).await;
    sit_out(&router, "roomy", 700);
    let started = std::time::Instant::now();
    let reply = send(&url).await;
    assert_eq!(reply.status(), 200);
    let waited = started.elapsed().as_millis();
    assert!((600..3_000).contains(&waited), "to its end: {waited} ms");
}

#[tokio::test]
async fn the_check_at_a_turns_end_waits_for_no_account() {
    let (base, _) = fake(revoked).await;
    let (url, router) = only_roomy(&base, Renewable::new("new", false)).await;
    sit_out(&router, "roomy", 2_000);
    let started = std::time::Instant::now();
    let reply = to(&url).header("x-cdeck-why", "claim check").send().await;
    assert_eq!(reply.unwrap().status(), 503);
    assert!(started.elapsed().as_millis() < 1_000, "said at once");
}

#[tokio::test]
async fn a_check_that_a_turn_waits_for_does_not_pace_a_throttled_account() {
    let throttled: Script = |_, _| (429, vec![("retry-after", "1")], "{}");
    let (base, seen) = fake(throttled).await;
    let (url, router) = only_roomy(&base, Renewable::new("new", false)).await;
    let reply = to(&url).header("x-cdeck-why", "claim check").send().await;
    assert_eq!(reply.unwrap().status(), 503);
    assert_eq!(seen.lock().unwrap().len(), 1, "it is asked once");
    drop(router);
}

#[tokio::test]
async fn a_check_that_a_turn_waits_for_goes_to_the_owners_server_last() {
    let ok: Script = |_, _| (200, vec![("content-type", "text/event-stream")], OK_STREAM);
    let (base, plan) = fake(ok).await;
    let (own, server) = fake(ok).await;
    let (url, router) = only_roomy(&base, Arc::new(Fixed)).await;
    let mine = LocalServer {
        name: "own".into(),
        url: own,
        model: "m".into(),
        context_window: None,
        tools: true,
        serves: Tier::T4,
    };
    {
        let snapshot = &mut router.routing.lock().unwrap().snapshot;
        snapshot.local = vec![mine];
        snapshot.accounts[1].eligible.push(Tier::T4);
    }
    let small =
        r#"{"model":"claude-haiku-4-5","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;
    let asked = || (server.lock().unwrap().len(), plan.lock().unwrap().len());
    let reply = to(&url).body(small).send().await.unwrap();
    assert_eq!((reply.status().as_u16(), asked()), (200, (1, 0)));
    let check = to(&url).body(small).header("x-cdeck-why", "claim check");
    let reply = check.send().await.unwrap();
    assert_eq!((reply.status().as_u16(), asked()), (200, (1, 1)));
    // Started on it: it is the one that was chosen.
    let mut own = to(&url).body(small).build().unwrap();
    let headers = own.headers_mut();
    headers.insert("x-cdeck-why", "claim check".parse().unwrap());
    headers.insert("x-cdeck-profile", "own".parse().unwrap());
    let reply = web_client().execute(own).await.unwrap();
    assert_eq!((reply.status().as_u16(), asked()), (200, (2, 1)));
}

#[tokio::test]
async fn a_request_nothing_can_take_in_time_fails_at_once() {
    let (base, seen) = fake(revoked).await;
    let home = tempfile::tempdir().unwrap();
    let logins = Renewable::new("new", false);
    let (url, router) = only_roomy_at(Some(home.path()), &base, logins).await;
    sit_out(&router, "roomy", 600_000);
    // Ends soon, but it is no target of an opus request: no reason to wait.
    sit_out(&router, "glm.chinese", 2_000);
    let started = std::time::Instant::now();
    let reply = send(&url).await;
    assert_eq!(reply.status(), 503);
    assert!(started.elapsed().as_millis() < 1_000, "said at once");
    let text = reply.text().await.unwrap();
    assert!(
        text.contains("roomy sits out for 10 min: throttled"),
        "{text}"
    );
    assert!(seen.lock().unwrap().is_empty());
    let row = crate::router::ledger::newest_first(home.path()).next();
    let row = row.unwrap();
    assert_eq!(
        (&row["status"], &row["team"]),
        (&503.into(), &"ours".into())
    );
}

/// Records which account each reply's quota was filed under, and says whose login it is.
struct Filing {
    own: bool,
    filed: Mutex<Vec<Option<String>>>,
}

impl Logins for Filing {
    fn token(&self, profile: &str) -> Result<String, String> {
        Ok(format!("oat-{profile}"))
    }
    fn refuse(&self, _: &str) {}
    fn renewing(&self) -> bool {
        false
    }
    fn observe(
        &self,
        owner: Option<&str>,
        _: crate::providers::ProviderId,
        _: &reqwest::header::HeaderMap,
    ) {
        self.filed.lock().unwrap().push(owner.map(str::to_owned));
    }
    fn holds(&self, _: &str, _: &reqwest::header::HeaderMap) -> bool {
        self.own
    }
}

/// A session that names a profile whose login it does not send is answered as ever, and its quota
/// is filed nowhere: filed under the name, a full account read as nearly empty and was ranked first.
#[tokio::test]
async fn a_session_under_another_profiles_name_files_no_quota() {
    for own in [true, false] {
        let (base, _seen) = fake(|_, _| (200, vec![], "{}")).await;
        let logins = Arc::new(Filing {
            own,
            filed: Mutex::new(Vec::new()),
        });
        let mut router = Router::new("zcr_test-token-0123456789abcdef".into(), &base);
        router.logins = Arc::clone(&logins) as Arc<dyn Logins>;
        let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(server::serve(listener, Arc::new(router)));
        assert_eq!(send(&url).await.status(), 200);
        let filed = logins.filed.lock().unwrap().clone();
        let expected = if own {
            vec![Some("gramini".to_owned())]
        } else {
            vec![]
        };
        assert_eq!(filed, expected, "own login: {own}");
    }
}
