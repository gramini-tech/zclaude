//! The router end to end on scratch ports: a real client, the Rust router,
//! and a fake Anthropic that records what reached it and streams its answer
//! back in pieces. Nothing touches 34317 or the real API.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::model::testkit::web_client;
use crate::router::listen;
use crate::router::server::{self, Router};
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

const STREAM: [&str; 3] = [
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-5\",\"usage\":{\"input_tokens\":3}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"pong \u{2500}\"}}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2},\"safeguard_results\":[]}\n\n",
];

#[derive(Debug, Clone, Default)]
struct Seen {
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A fake Anthropic on a scratch port: records the request, streams STREAM in three chunks.
async fn fake_anthropic() -> (String, Arc<Mutex<Option<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(None));
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let record = Arc::clone(&record);
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let record = Arc::clone(&record);
                    async move {
                        let target = request
                            .uri()
                            .path_and_query()
                            .map_or("", |pq| pq.as_str())
                            .to_owned();
                        let headers = request
                            .headers()
                            .iter()
                            .map(|(k, v)| {
                                (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned())
                            })
                            .collect();
                        let body = request
                            .into_body()
                            .collect()
                            .await
                            .unwrap()
                            .to_bytes()
                            .to_vec();
                        let slow = target.starts_with("/v1/slow");
                        *record.lock().unwrap() = Some(Seen {
                            target,
                            headers,
                            body,
                        });
                        if slow {
                            let error = r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
                            let response = Response::builder()
                                .status(429)
                                .header("content-type", "application/json")
                                .body(http_body_util::Either::Right(http_body_util::Full::new(
                                    Bytes::from_static(error.as_bytes()),
                                )))
                                .unwrap();
                            return Ok::<_, Infallible>(response);
                        }
                        let chunks = futures_util::stream::unfold(0usize, |i| async move {
                            let chunk = STREAM.get(i)?;
                            tokio::time::sleep(Duration::from_millis(15)).await;
                            Some((
                                Ok::<_, Infallible>(Frame::data(Bytes::from_static(
                                    chunk.as_bytes(),
                                ))),
                                i + 1,
                            ))
                        });
                        let response = Response::builder()
                            .header("content-type", "text/event-stream")
                            .header("anthropic-ratelimit-unified-5h-utilization", "0.42")
                            .body(http_body_util::Either::Left(StreamBody::new(chunks)))
                            .unwrap();
                        Ok::<_, Infallible>(response)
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

async fn router_at(base: &str, body_cap: Option<usize>) -> String {
    router_with_home(base, body_cap, None).await
}

async fn router_with_home(
    base: &str,
    body_cap: Option<usize>,
    home: Option<std::path::PathBuf>,
) -> String {
    let mut router = Router::new("zcr_test-token-0123456789abcdef".into(), base);
    router.home = home;
    if let Some(cap) = body_cap {
        router.body_cap = cap;
    }
    let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::new(router)));
    url
}

#[tokio::test]
async fn relays_a_session_request_and_its_stream_byte_for_byte() {
    let (base, seen) = fake_anthropic().await;
    let router = router_at(&base, None).await;
    let client = web_client();
    let body = r#"{"model":"claude-opus-5","stream":true,"safeguards":{"m":1},"messages":[{"role":"user","content":"ping"}]}"#;
    let response = client
        .post(format!("{router}/v1/messages?beta=true"))
        .header("authorization", "Bearer client-oauth")
        .header(
            "anthropic-beta",
            "oauth-2025-04-20, dangerous-tool-use-2026-09-03",
        )
        .header("anthropic-version", "1999-01-01")
        .header("x-cdeck-token", "zcr_test-token-0123456789abcdef")
        .header("x-cdeck-profile", "gramini")
        .header("x-claude-code-session-id", "s-1")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-cdeck-target"], "session/own login");
    assert_eq!(
        response.headers()["anthropic-ratelimit-unified-5h-utilization"],
        "0.42"
    );
    let streamed = response.bytes().await.unwrap();
    assert_eq!(
        streamed,
        STREAM.concat().as_bytes(),
        "the stream arrives unchanged"
    );

    let seen = seen.lock().unwrap().clone().unwrap();
    assert_eq!(
        seen.target, "/v1/messages?beta=true",
        "path and query go on"
    );
    assert_eq!(
        seen.body,
        body.as_bytes(),
        "the body goes on byte for byte, safeguards included"
    );
    let header = |k: &str| {
        seen.headers
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("authorization"), Some("Bearer client-oauth"));
    assert_eq!(
        header("anthropic-beta"),
        Some("oauth-2025-04-20,dangerous-tool-use-2026-09-03")
    );
    assert_eq!(header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(header("accept-encoding"), Some("identity"));
    assert_eq!(header("x-claude-code-session-id"), Some("s-1"));
    assert_eq!(
        header("x-cdeck-token"),
        None,
        "the admission token never leaves the machine"
    );
    assert_eq!(header("x-cdeck-profile"), None);

    let health = client
        .get(format!("{router}/__cdeck/healthz"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let health: serde_json::Value = serde_json::from_str(&health).unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["served"], 1);
    assert!(health["lastServedAt"].is_u64());
}

#[tokio::test]
async fn refuses_a_foreign_host_and_an_oversized_body_with_nodes_envelope() {
    let (base, _seen) = fake_anthropic().await;
    let router = router_at(&base, Some(1_024)).await;
    let client = web_client();
    let foreign = client
        .post(format!("{router}/v1/messages"))
        .header("host", "evil.example")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    let text = foreign.text().await.unwrap();
    assert_eq!(
        text,
        r#"{"type":"error","error":{"type":"permission_error","message":"this router answers to its loopback address, an IP address or this machine's own name"}}"#
    );
    let big = client
        .post(format!("{router}/v1/messages"))
        .body(vec![b'x'; 4_096])
        .send()
        .await
        .unwrap();
    assert_eq!(big.status(), 413);
    assert!(
        big.text()
            .await
            .unwrap()
            .contains("the request body is larger than 1024 bytes")
    );
}

#[tokio::test]
async fn ledgers_a_streamed_turn_and_a_whole_error_as_node_does() {
    let (base, _seen) = fake_anthropic().await;
    let home = tempfile::tempdir().unwrap();
    let router = router_with_home(&base, None, Some(home.path().to_owned())).await;
    let client = web_client();
    let turn = r#"{"model":"claude-opus-5[1m]","stream":true,"messages":[{"role":"user","content":"ping"}]}"#;
    let streamed = client
        .post(format!("{router}/v1/messages"))
        .header("x-cdeck-profile", " gramini ")
        .header("x-claude-code-session-id", "theirs")
        .header("x-cdeck-session", "ours")
        .header("x-cdeck-why", "claim check")
        .body(turn)
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.headers()["x-cdeck-tier"], "T2");
    assert_eq!(streamed.headers()["x-cdeck-model"], "claude-opus-5");
    streamed.bytes().await.unwrap();
    let refused = client
        .post(format!("{router}/v1/slow"))
        .header("x-claude-code-session-id", "theirs")
        .body("not json")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 429);
    assert!(
        refused.text().await.unwrap().contains("slow down"),
        "the upstream's error body, unchanged"
    );
    // The stream's row is written when its body ends; give the server a moment.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rows: Vec<serde_json::Value> = crate::router::ledger::newest_first(home.path()).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let (error, turn) = (&rows[0], &rows[1]);
    assert_eq!(turn["tier"], "T2");
    assert_eq!(turn["model"], "claude-opus-5", "the stream's own model id");
    assert_eq!(turn["session"], "gramini");
    assert_eq!(
        (&turn["team"], &error["team"]),
        (&"ours".into(), &"theirs".into())
    );
    assert_eq!(
        (&turn["why"], error.get("why")),
        (&"claim check".into(), None)
    );
    assert_eq!(turn["account"], "gramini");
    assert_eq!(turn["via"], "own login");
    assert_eq!(
        turn["usage"],
        serde_json::json!({"input": 3, "output": 2, "cacheRead": 0, "cacheCreation": 0})
    );
    assert_eq!(turn["status"], 200);
    assert_eq!(error["status"], 429);
    assert_eq!(
        error["tier"], "T2",
        "a body that is not JSON is routed as T2, master work"
    );
    assert_eq!(error["error"], "rate_limit_error: slow down");
    assert_eq!(
        error["usage"],
        serde_json::json!({"input": 0, "output": 0, "cacheRead": 0, "cacheCreation": 0})
    );
}

/// A provider that streams a start and then `pieces` of eight letters, one every 60 ms, and then
/// either ends as it should or says nothing more.
async fn slow_anthropic(pieces: usize, ends: bool) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = [0; 4096];
        let _ = stream.read(&mut asked).await;
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(STREAM[0].as_bytes()).await.unwrap();
        for _ in 0..pieces {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let piece = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"thinking\"}}\n\n";
            let _ = stream.write_all(piece.as_bytes()).await;
        }
        if ends {
            stream.write_all(STREAM[2].as_bytes()).await.unwrap();
        } else {
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
    base
}

#[tokio::test]
async fn a_reply_may_take_long_and_only_a_silent_one_is_ended_and_is_counted_by_its_text() {
    const SILENCE: Duration = Duration::from_millis(400);
    for (pieces, ends, output) in [(12, true, 2), (6, false, 12)] {
        let base = slow_anthropic(pieces, ends).await;
        let home = tempfile::tempdir().unwrap();
        let mut router = Router::new("t".to_owned(), &base);
        router.home = Some(home.path().to_owned());
        router.allow_silence(SILENCE);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(server::serve(listener, Arc::new(router)));
        let begun = std::time::Instant::now();
        let reply = web_client()
            .post(format!("{at}/v1/messages"))
            .body(r#"{"model":"claude-opus-5","stream":true,"messages":[]}"#)
            .send()
            .await
            .unwrap();
        let whole = tokio::time::timeout(Duration::from_secs(10), reply.bytes()).await;
        assert_eq!(whole.expect("a silent reply ends").is_ok(), ends);
        assert!(begun.elapsed() > SILENCE, "it took longer than one silence");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let row = crate::router::ledger::newest_first(home.path())
            .next()
            .unwrap();
        assert_eq!(row["usage"]["output"], output, "{row}");
        assert_eq!(row["error"].is_null(), ends, "{row}");
    }
}
