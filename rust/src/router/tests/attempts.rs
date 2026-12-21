//! The attempt loop end to end on scratch ports: a fake Anthropic that
//! answers by login (a spent quota, a burst, a refused token), and the router
//! rotating, pacing or surfacing as Node's does.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use crate::router::attempt::Logins;
use crate::router::select::{Account, Snapshot};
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
}

async fn router_with(base: &str, home: &std::path::Path) -> String {
    let mut router = Router::new("zcr_test-token-0123456789abcdef".into(), base);
    router.home = Some(home.to_owned());
    router.logins = Box::new(Fixed);
    router.routing.lock().unwrap().snapshot = Snapshot {
        accounts: vec![
            Account {
                name: "gramini".into(),
                eligible: vec!["opus".into()],
            },
            Account {
                name: "roomy".into(),
                eligible: vec!["opus".into()],
            },
        ],
        ..Snapshot::default()
    };
    let listener = server::bind(0, server::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::new(router)));
    url
}

async fn send(router: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{router}/v1/messages"))
        .header("authorization", "Bearer client")
        .header("x-zclaude-token", "zcr_test-token-0123456789abcdef")
        .header("x-zclaude-profile", "gramini")
        .body(r#"{"model":"claude-opus-5","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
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
    assert_eq!(reply.headers()["x-zclaude-target"], "any/roomy");
    assert_eq!(reply.headers()["x-zclaude-attempt"], "2");
    assert_eq!(reply.text().await.unwrap(), OK_STREAM);
    assert_eq!(
        *seen.lock().unwrap(),
        ["Bearer client", "Bearer oat-roomy"],
        "the spent login once, then roomy's own"
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let row = &crate::router::ledger::read_recent(home.path(), 1)[0];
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
    assert_eq!(again.headers()["x-zclaude-target"], "any/roomy");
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
        reply.headers()["x-zclaude-target"],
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
