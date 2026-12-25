//! The Google driver against a fake Google: a local HTTP server that records what arrives.
//! Nothing here reaches the real service.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use bytes::Bytes;
use http::{HeaderMap, Method};
use serde_json::{Value, json};

use super::*;
use crate::model::tiers::Tier;
use crate::providers::counted::{Counted, Counter};
use crate::providers::{Burst, COOLDOWN_CAP_MS, Credential, Penalty, PenaltyScope};

/// 21 Dec 2026, 20:00 UTC: 12:00 PST, eight hours after Pacific midnight.
const NOW: f64 = 1_797_883_200_000.0;
const KEY: &str = "AIzaSyFAKE-test-key-not-real-0123456789";

// ---------------------------------------------------------------------------------------
// A fake Google.

#[derive(Debug, Clone)]
struct Seen {
    request_line: String,
    /// Header names lowercased.
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    fn names(&self) -> Vec<&str> {
        self.headers.iter().map(|(n, _)| n.as_str()).collect()
    }
}

struct Fake {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    /// Answers each connection, in turn, with the next `(status, body)`.
    fn answering(replies: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for (status, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                let (head_end, length) = loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..at]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (at + 4, length);
                    }
                    if n == 0 {
                        return;
                    }
                };
                while raw.len() < head_end + length {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                let head = String::from_utf8_lossy(&raw[..head_end - 4]).into_owned();
                let mut lines = head.lines();
                let request_line = lines.next().unwrap_or_default().to_owned();
                let headers = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(n, v)| (n.trim().to_lowercase(), v.trim().to_owned()))
                    .collect();
                record.lock().unwrap().push(Seen {
                    request_line,
                    headers,
                    body: String::from_utf8_lossy(&raw[head_end..]).into_owned(),
                });
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        Self { base, seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// Sends a prepared request as the attempt loop does.
fn send(up: &Upstream) -> u16 {
    reqwest::blocking::Client::new()
        .request(up.method.clone(), &up.url)
        .headers(up.headers.clone())
        .body(up.body.clone())
        .send()
        .unwrap()
        .status()
        .as_u16()
}

// ---------------------------------------------------------------------------------------
// The request as Claude Code sends it.

fn claude_code_headers(session: Option<&str>) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in [
        ("authorization", "Bearer sk-ant-oat01-client"),
        ("x-api-key", "sk-ant-client"),
        ("anthropic-version", "2023-06-01"),
        (
            "anthropic-beta",
            "oauth-2025-04-20,interleaved-thinking-2025-05-14",
        ),
        ("anthropic-dangerous-direct-browser-access", "true"),
        ("user-agent", "claude-cli/2.1.0 (external, cli)"),
        ("x-app", "cli"),
        ("x-stainless-os", "MacOS"),
        ("x-stainless-lang", "js"),
        ("x-cdeck-profile", "research"),
        ("content-type", "application/json"),
        ("accept", "application/json"),
        ("accept-encoding", "gzip, br"),
        ("connection", "keep-alive"),
    ] {
        h.insert(
            http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    if let Some(session) = session {
        h.insert("x-claude-code-session-id", session.parse().unwrap());
    }
    h
}

fn request_body(stream: bool) -> Value {
    let mut body: Value =
        serde_json::from_str(include_str!("../translate/fixtures/anthropic_request.json")).unwrap();
    body["stream"] = json!(stream);
    body
}

struct Call {
    headers: HeaderMap,
    body: crate::providers::body::Body,
    raw: Bytes,
    access: Access,
    method: Method,
}

impl Call {
    fn new(stream: bool, session: Option<&str>) -> Self {
        let body = request_body(stream);
        Self {
            headers: claude_code_headers(session),
            raw: Bytes::from(body.to_string()),
            body: crate::providers::body::Body::from(&body),
            access: Access::secret(KEY),
            method: Method::POST,
        }
    }

    fn at(mut self, base: &str) -> Self {
        self.access.endpoint = Some(base.to_owned());
        self
    }

    fn outbound<'a>(&'a self, model: &'a str) -> Outbound<'a> {
        Outbound {
            method: &self.method,
            path_and_query: "/v1/messages?beta=true",
            headers: &self.headers,
            body: Some(&self.body),
            raw_body: &self.raw,
            account: "research",
            access: &self.access,
            model,
            one_million: false,
        }
    }
}

fn driver() -> (Google, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    (Google::at_home(home.path().to_path_buf()), home)
}

// ---------------------------------------------------------------------------------------
// Declarations.

#[test]
fn the_driver_declares_an_api_key_account_that_syncs_and_cannot_launch_claude_code() {
    let (google, _home) = driver();
    assert_eq!(google.id(), ProviderId::Google);
    let scheme = google.auth().first().copied().unwrap();
    assert_eq!(scheme.kind, AuthKind::ApiKey);
    assert!(scheme.enabled && scheme.syncs);
    assert_eq!(scheme.isolation, Isolation::PerProcessEnv);
    assert_eq!(scheme.refresher, Refresher::Nobody);
    assert_eq!(
        scheme.sign_in,
        [SignIn::PasteKey, SignIn::EnvKey("GEMINI_API_KEY")]
    );
    assert_eq!(
        google.header_policy(),
        HeaderPolicy::Allow(&["content-type", "accept"])
    );
    assert!(google.launch_env(&Value::Null).is_none());
    assert!(google.translator().is_some());
    assert!(
        google.poll(None, &Credential::None).is_err(),
        "no usage source"
    );
    let caps = google.caps(&ModelEntry {
        id: "gemini-4-neon".into(),
        label: None,
        tier: Some(Tier::T2),
        context_window: Some(1_048_576),
        max_output: Some(65_536),
        released_at: None,
    });
    assert!(!caps.messages_native && caps.tools && !caps.cache_control && caps.images);
    assert_eq!(caps.thinking, Thinking::None);
    assert_eq!(caps.context_window, Some(1_048_576));
    assert_eq!(caps.max_output, Some(65_536));
}

#[test]
fn the_registry_lists_google_as_an_addable_provider() {
    let listing = crate::providers::listing();
    let entry = listing.iter().find(|e| e.id == ProviderId::Google).unwrap();
    let way = &entry.ways[0];
    assert!(entry.enabled && way.syncs && entry.models_only);
    assert_eq!(entry.asks[0].name, "project");
    let kinds: Vec<&str> = way.sign_in.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, ["pasteKey", "envKey"]);
    assert_eq!(way.sign_in[1].environment, Some("GEMINI_API_KEY"));
    assert_eq!(
        crate::providers::driver(ProviderId::Google).label(),
        "Google Gemini"
    );
}

#[test]
fn billing_follows_each_declared_limits_shape() {
    let (google, _home) = driver();
    assert_eq!(
        google.billing(&json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12})),
        Billing::Credits {
            monthly_usd: 10.0,
            rollover_months: 12
        }
    );
    assert_eq!(
        google.billing(&json!({"plan": "metered", "dailyBudgetUsd": 5})),
        Billing::Metered {
            daily_budget_usd: 5.0
        }
    );
    assert_eq!(google.billing(&json!({"plan": "free"})), Billing::Free);
    assert_eq!(google.billing(&Value::Null), Billing::Free);
    assert_eq!(google.plan(&Billing::Free), Some("Gemini API (free tier)"));
}

#[test]
fn project_ids_are_checked_and_spelled_once() {
    assert!(is_project("my-research-1234"));
    assert!(is_project("123456789012"));
    for bad in [
        "",
        "Short",
        "abc",
        "-leading-dash1",
        "trailing-dash-",
        "has space here",
        "UPPER-case-id1",
    ] {
        assert!(!is_project(bad), "{bad}");
    }
    assert_eq!(identity(" my-research-1234 "), "google:my-research-1234");
}

// ---------------------------------------------------------------------------------------
// Prepare.

#[test]
fn a_streamed_request_goes_to_stream_generate_content_with_the_key_in_a_header() {
    let (google, _home) = driver();
    let fake = Fake::answering(vec![(200, "{}".into())]);
    let call = Call::new(true, Some("sess-9")).at(&fake.base);
    let up = google.prepare(&call.outbound("gemini-4-neon")).unwrap();
    assert!(up.translated);
    assert_eq!(up.method, Method::POST);
    assert_eq!(
        up.url,
        format!(
            "{}/v1beta/models/gemini-4-neon:streamGenerateContent?alt=sse",
            fake.base
        )
    );
    assert_eq!(send(&up), 200);
    let seen = &fake.seen()[0];
    assert_eq!(
        seen.request_line,
        "POST /v1beta/models/gemini-4-neon:streamGenerateContent?alt=sse HTTP/1.1"
    );
    assert_eq!(seen.header("x-goog-api-key"), Some(KEY));
    assert_eq!(seen.header("accept"), Some("text/event-stream"));
    assert_eq!(seen.header("content-type"), Some("application/json"));
    assert_eq!(seen.header("accept-encoding"), Some("identity"));
    let body: Value = serde_json::from_str(&seen.body).unwrap();
    assert!(body.get("contents").is_some(), "a Gemini body: {body}");
    assert!(body.get("messages").is_none(), "not an Anthropic body");
}

#[test]
fn a_request_that_did_not_ask_to_stream_goes_to_generate_content() {
    let (google, _home) = driver();
    let fake = Fake::answering(vec![(200, "{}".into())]);
    let call = Call::new(false, None).at(&fake.base);
    let up = google
        .prepare(&call.outbound("models/gemini-4-hydrogen"))
        .unwrap();
    assert_eq!(send(&up), 200);
    let seen = &fake.seen()[0];
    assert_eq!(
        seen.request_line, "POST /v1beta/models/gemini-4-hydrogen:generateContent HTTP/1.1",
        "the `models/` prefix is not doubled and there is no query"
    );
    assert_eq!(seen.header("accept"), Some("application/json"));
}

#[test]
fn claude_code_s_identity_headers_never_reach_google_and_the_key_is_never_in_the_url() {
    let (google, _home) = driver();
    let fake = Fake::answering(vec![(200, "{}".into())]);
    let call = Call::new(true, Some("sess-9")).at(&fake.base);
    let up = google.prepare(&call.outbound("gemini-4-neon")).unwrap();
    send(&up);
    let seen = &fake.seen()[0];
    for gone in [
        "authorization",
        "x-api-key",
        "anthropic-version",
        "anthropic-beta",
        "anthropic-dangerous-direct-browser-access",
        "x-app",
        "x-stainless-os",
        "x-stainless-lang",
        "x-cdeck-profile",
        "x-claude-code-session-id",
    ] {
        assert!(
            !seen.names().contains(&gone),
            "{gone} went to Google: {:?}",
            seen.names()
        );
    }
    let agent = seen.header("user-agent").unwrap();
    assert!(
        agent.starts_with("cdeck/") && !agent.contains("claude-cli"),
        "its own agent: {agent}"
    );
    assert!(
        !seen.request_line.contains(KEY) && !seen.request_line.contains("key="),
        "no key in the URL: {}",
        seen.request_line
    );
    assert!(!up.url.contains("key=") && !up.url.contains(KEY));
    assert!(!seen.body.contains(KEY), "nor in the body");
    assert!(
        up.headers.get(KEY_HEADER).unwrap().is_sensitive(),
        "never logged"
    );
}

#[test]
fn the_profile_s_extra_headers_are_added_but_never_replace_the_driver_s() {
    let (google, _home) = driver();
    let mut call = Call::new(false, None);
    call.access.headers = vec![
        (
            "x-goog-user-project".to_owned(),
            "my-research-1234".to_owned(),
        ),
        ("user-agent".to_owned(), "spoofed".to_owned()),
    ];
    let up = google.prepare(&call.outbound("gemini-4-neon")).unwrap();
    assert_eq!(
        up.headers.get("x-goog-user-project").unwrap(),
        "my-research-1234"
    );
    assert!(
        up.headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("cdeck/")
    );
    assert!(
        up.url
            .starts_with("https://generativelanguage.googleapis.com/v1beta/models/")
    );
}

#[test]
fn a_request_google_cannot_take_is_refused_before_anything_is_sent() {
    let (google, _home) = driver();
    let mut call = Call::new(false, None);
    call.access.credential = Credential::Session;
    assert!(
        google.prepare(&call.outbound("gemini-4-neon")).is_err(),
        "no key"
    );
    call.access.credential = Credential::Secret(KEY.to_owned());
    for bad in ["", "gemini/../../x", "gemini 4", "gemini-4?key=x"] {
        assert!(google.prepare(&call.outbound(bad)).is_err(), "{bad}");
    }
    let mut out = call.outbound("gemini-4-neon");
    out.body = None;
    assert!(google.prepare(&out).is_err(), "not JSON");
    call.access.credential = Credential::Secret("bad\nkey".to_owned());
    assert!(google.prepare(&call.outbound("gemini-4-neon")).is_err());
}

#[test]
fn the_session_header_keys_the_signature_store_and_the_account_is_the_fallback() {
    let home = tempfile::tempdir().unwrap();
    let google = Google::at_home(home.path().to_path_buf());
    // A reply with a signed call, translated under session sess-9.
    let signed: Value = serde_json::from_str(include_str!(
        "../translate/fixtures/gemini_parallel_calls.json"
    ))
    .unwrap();
    let message = google
        .translator()
        .unwrap()
        .response(&signed, "sess-9")
        .unwrap();
    let file = home.path().join("router/signatures/sess-9.json");
    assert!(file.exists(), "persisted under the session: {file:?}");
    // The next request replays that call.
    let replay = json!({
        "model": "claude-sonnet-5-5", "max_tokens": 100, "stream": false,
        "messages": [
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": message["content"]},
        ],
    });
    let with = |session: Option<&str>| {
        let mut call = Call::new(false, session);
        call.body = crate::providers::body::Body::from(&replay);
        google
            .prepare(&call.outbound("gemini-4-neon"))
            .map(|up| String::from_utf8(up.body.to_vec()).unwrap())
            .unwrap()
    };
    assert!(
        with(Some("sess-9")).contains("sig-call-a"),
        "found under the session"
    );
    let elsewhere = with(None);
    assert!(
        !elsewhere.contains("sig-call-a") && elsewhere.contains(DUMMY),
        "another session (here the account) takes the documented dummy"
    );
    // A restarted driver reads the file back.
    let restarted = Google::at_home(home.path().to_path_buf());
    let mut call = Call::new(false, Some("sess-9"));
    call.body = crate::providers::body::Body::from(&replay);
    let body = String::from_utf8(
        restarted
            .prepare(&call.outbound("gemini-4-neon"))
            .unwrap()
            .body
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("sig-call-a"));
}

const DUMMY: &str = "skip_thought_signature_validator";

// ---------------------------------------------------------------------------------------
// Catalog.

#[test]
fn the_catalog_reads_every_page_with_the_key_in_a_header_and_tiers_each_model() {
    let page1 = include_str!("fixtures/models_list_page1.json").to_owned();
    let page2 = include_str!("fixtures/models_list_page2.json").to_owned();
    let fake = Fake::answering(vec![(200, page1), (200, page2)]);
    let (google, _home) = driver();
    let models = google
        .catalog(&Access::new(
            Some(&fake.base),
            Credential::Secret(KEY.to_owned()),
        ))
        .unwrap();
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0]
            .request_line
            .starts_with("GET /v1beta/models?pageSize=1000 ")
    );
    assert!(
        seen[1].request_line.contains("pageToken=page+2%2F%3D%3D"),
        "the token is encoded: {}",
        seen[1].request_line
    );
    for s in &seen {
        assert_eq!(s.header("x-goog-api-key"), Some(KEY));
        assert!(!s.request_line.contains(KEY));
    }
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert!(
        !ids.contains(&"text-embedding-9"),
        "an embedding model is not offered: {ids:?}"
    );
    assert_eq!(models.len(), 3, "{ids:?}");
    let neon = models.iter().find(|m| m.id == "gemini-4-neon").unwrap();
    assert_eq!(neon.tier, Some(Tier::T2));
    assert_eq!(neon.context_window, Some(1_048_576));
    assert_eq!(neon.max_output, Some(65_536));
    assert_eq!(neon.label.as_deref(), Some("Gemini 4 Neon"));
    let hydrogen = models.iter().find(|m| m.id == "gemini-4-hydrogen").unwrap();
    assert_eq!(hydrogen.tier, Some(Tier::T3));
    let unlisted = models.iter().find(|m| m.id == "gemini-9-unlisted").unwrap();
    assert_eq!(
        unlisted.tier, None,
        "the table does not know it, so it is offered to nothing"
    );
}

#[test]
fn the_catalog_needs_a_key_and_a_usable_answer() {
    let (google, _home) = driver();
    assert!(
        google
            .catalog(&Access::new(None, Credential::None))
            .is_err()
    );
    let fake = Fake::answering(vec![(200, r#"{"models": []}"#.into()), (403, "{}".into())]);
    let key = Access::new(Some(&fake.base), Credential::Secret(KEY.to_owned()));
    assert!(google.catalog(&key).is_err(), "nothing usable");
    assert_eq!(google.catalog(&key).unwrap_err(), "HTTP 403");
}

// ---------------------------------------------------------------------------------------
// Verdicts.

fn fixture(index: usize) -> Vec<u8> {
    let all: Vec<Value> =
        serde_json::from_str(include_str!("../translate/fixtures/gemini_errors.json")).unwrap();
    let body = &all[index]["body"];
    body.as_str()
        .map_or_else(|| body.to_string().into_bytes(), |t| t.as_bytes().to_vec())
}

#[allow(clippy::needless_pass_by_value)] // call sites build the details inline
fn error(status: u16, status_word: &str, message: &str, details: Value) -> Vec<u8> {
    json!({"error": {"code": status, "message": message, "status": status_word, "details": details}})
        .to_string()
        .into_bytes()
}

fn info(reason: &str) -> Value {
    json!([{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": reason, "domain": "googleapis.com"}])
}

fn quota(id: &str, delay: Option<&str>) -> Value {
    let mut details = vec![json!({
        "@type": "type.googleapis.com/google.rpc.QuotaFailure",
        "violations": [{"quotaMetric": "generativelanguage.googleapis.com/x", "quotaId": id}]
    })];
    if let Some(delay) = delay {
        details.push(
            json!({"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": delay}),
        );
    }
    Value::Array(details)
}

struct Verdicts {
    headers: HeaderMap,
}

impl Verdicts {
    fn new() -> Self {
        Self {
            headers: HeaderMap::new(),
        }
    }

    fn judge(
        &self,
        status: u16,
        body: &[u8],
        attempts: u64,
        tier: Option<Tier>,
        now_ms: f64,
    ) -> Verdict {
        classify_with(
            &self.headers,
            status,
            Some(body),
            None,
            false,
            attempts,
            tier,
            now_ms,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_with(
    headers: &HeaderMap,
    status: u16,
    body: Option<&[u8]>,
    error: Option<&str>,
    streamed: bool,
    attempts: u64,
    tier: Option<Tier>,
    now_ms: f64,
) -> Verdict {
    verdict::classify(&Reply {
        status,
        headers,
        body,
        error,
        streamed,
        now_ms,
        attempts,
        burst: Burst::default(),
        tier,
        jitter: 0.0,
    })
}

fn next_of(verdict: Verdict) -> (Option<Penalty>, String) {
    match verdict {
        Verdict::Next { penalty, why } => (penalty, why),
        other => panic!("expected Next, got {other:?}"),
    }
}

fn account(for_ms: u64) -> Penalty {
    Penalty {
        scope: PenaltyScope::Account,
        for_ms: Some(for_ms),
        why: String::new(),
    }
}

fn penalty_ms(verdict: &Verdict) -> Option<u64> {
    match verdict {
        Verdict::Next {
            penalty: Some(p), ..
        } => p.for_ms,
        _ => None,
    }
}

#[test]
fn an_answer_is_served() {
    assert_eq!(
        Verdicts::new().judge(200, b"{}", 0, None, NOW),
        Verdict::Serve
    );
}

#[test]
fn a_refused_key_takes_the_account_out_for_the_cap_with_a_clear_why() {
    let v = Verdicts::new();
    let (penalty, why) = next_of(v.judge(400, &fixture(0), 0, None, NOW));
    assert_eq!(
        penalty.map(|p| (p.scope, p.for_ms)),
        Some((PenaltyScope::Account, Some(COOLDOWN_CAP_MS)))
    );
    assert!(
        why.contains("rejected the key") && why.contains("API_KEY_INVALID"),
        "{why}"
    );
    // The same for a 401.
    assert_eq!(
        penalty_ms(&v.judge(
            401,
            &error(401, "UNAUTHENTICATED", "no", json!([])),
            0,
            None,
            NOW
        )),
        Some(COOLDOWN_CAP_MS)
    );
}

#[test]
fn every_403_is_an_account_refusal_named_by_its_reason() {
    let v = Verdicts::new();
    let cases = [
        (fixture(1), "disabled"),
        (
            error(
                403,
                "PERMISSION_DENIED",
                "Your API key was reported as leaked. Please use another API key.",
                json!([]),
            ),
            "leaked",
        ),
        (
            error(
                403,
                "PERMISSION_DENIED",
                "denied",
                info("FREE_TIER_VERIFICATION_REQUIRED"),
            ),
            "verification",
        ),
        (
            error(
                403,
                "PERMISSION_DENIED",
                "denied",
                info("API_KEY_SERVICE_BLOCKED"),
            ),
            "blocked",
        ),
        (
            error(403, "PERMISSION_DENIED", "something else", json!([])),
            "refused the key's access",
        ),
    ];
    for (body, word) in cases {
        let verdict = v.judge(403, &body, 0, None, NOW);
        let (penalty, why) = next_of(verdict.clone());
        assert_eq!(
            penalty.map(|p| p.for_ms),
            Some(Some(COOLDOWN_CAP_MS)),
            "{word}"
        );
        assert!(why.contains(word), "{word}: {why}");
    }
}

#[test]
fn a_spent_prepay_balance_waits_for_the_credit_or_the_cap_whichever_is_sooner() {
    let v = Verdicts::new();
    let body = error(
        402,
        "FAILED_PRECONDITION",
        "prepayment credits are depleted",
        json!([]),
    );
    // Mid month: the cap.
    assert_eq!(
        penalty_ms(&v.judge(402, &body, 0, None, NOW)),
        Some(COOLDOWN_CAP_MS)
    );
    // Two hours before the Pacific month turns (1 Jan 2027 08:00 UTC).
    let two_hours_early = 1_798_790_400_000.0 - 2.0 * 3_600_000.0;
    assert_eq!(
        penalty_ms(&v.judge(402, &body, 0, None, two_hours_early)),
        Some(2 * 3_600_000)
    );
    // A body that is not JSON still takes the same road.
    assert!(matches!(
        v.judge(402, b"upstream closed", 0, None, NOW),
        Verdict::Next { .. }
    ));
}

#[test]
fn a_per_minute_429_waits_a_short_delay_once_and_then_moves_on() {
    let v = Verdicts::new();
    let short = error(
        429,
        "RESOURCE_EXHAUSTED",
        "x",
        quota(
            "GenerateRequestsPerMinutePerProjectPerModel-FreeTier",
            Some("4s"),
        ),
    );
    assert_eq!(
        v.judge(429, &short, 0, None, NOW),
        Verdict::RetrySame { after_ms: 4_000 }
    );
    let (penalty, why) = next_of(v.judge(429, &short, 1, None, NOW));
    assert_eq!(
        penalty.unwrap(),
        Penalty {
            scope: PenaltyScope::Account,
            for_ms: Some(4_000),
            why: penalty_why(&why)
        }
    );
    // The fixture's 13 s is too long to wait for: move on, out for that long.
    let (penalty, why) = next_of(v.judge(429, &fixture(2), 0, None, NOW));
    assert_eq!(penalty.map(|p| p.for_ms), Some(Some(13_000)));
    assert!(
        why.contains("per-minute") && why.contains("free tier"),
        "{why}"
    );
    // No delay named: a minute.
    let bare = error(
        429,
        "RESOURCE_EXHAUSTED",
        "x",
        quota("GenerateContentInputTokensPerMinutePerProject", None),
    );
    assert_eq!(penalty_ms(&v.judge(429, &bare, 0, None, NOW)), Some(60_000));
}

fn penalty_why(why: &str) -> String {
    // The penalty's reason is the first half of the verdict's.
    why.split(" (answered").next().unwrap().to_owned()
}

#[test]
fn a_model_scoped_quota_binds_only_the_requests_tier() {
    let v = Verdicts::new();
    let (penalty, _) = next_of(v.judge(429, &fixture(2), 0, Some(Tier::T3), NOW));
    assert_eq!(penalty.unwrap().scope, PenaltyScope::Tiers(vec![Tier::T3]));
    let project_wide = error(
        429,
        "RESOURCE_EXHAUSTED",
        "x",
        quota("GenerateRequestsPerMinutePerProject", Some("30s")),
    );
    let (penalty, _) = next_of(v.judge(429, &project_wide, 0, Some(Tier::T3), NOW));
    assert_eq!(
        penalty.unwrap().scope,
        PenaltyScope::Account,
        "a project quota binds everything"
    );
}

#[test]
fn a_per_day_429_sits_out_until_midnight_pacific() {
    let v = Verdicts::new();
    // 12:00 PST: twelve hours to the next midnight.
    let (penalty, why) = next_of(v.judge(429, &fixture(3), 0, None, NOW));
    assert_eq!(penalty.map(|p| p.for_ms), Some(Some(12 * 3_600_000)));
    assert!(why.contains("midnight Pacific"), "{why}");
    // One minute before midnight PST (08:00 UTC on 22 Dec).
    let late = 1_797_883_200_000.0 - 12.0 * 3_600_000.0 + 24.0 * 3_600_000.0 - 60_000.0;
    assert_eq!(
        penalty_ms(&v.judge(429, &fixture(3), 0, None, late)),
        Some(60_000)
    );
    // The same in July, on daylight time: 15:00 UTC is 08:00 PDT, sixteen hours to midnight.
    let july = 1_784_127_600_000.0;
    assert_eq!(
        penalty_ms(&v.judge(429, &fixture(3), 0, None, july)),
        Some(16 * 3_600_000)
    );
    // A day beats a minute when both are named; a day never retries.
    let both = error(
        429,
        "RESOURCE_EXHAUSTED",
        "x",
        json!([
        {"@type": "type.googleapis.com/google.rpc.QuotaFailure", "violations": [
            {"quotaId": "GenerateRequestsPerMinutePerProjectPerModel-FreeTier"},
            {"quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]},
        {"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "2s"}]),
    );
    assert_eq!(
        penalty_ms(&v.judge(429, &both, 0, None, NOW)),
        Some(12 * 3_600_000)
    );
}

#[test]
fn a_429_with_no_quota_detail_moves_on_once_and_never_loops() {
    let v = Verdicts::new();
    for body in [
        error(
            429,
            "RESOURCE_EXHAUSTED",
            "Resource has been exhausted",
            json!([]),
        ),
        b"{}".to_vec(),
        b"<html>429</html>".to_vec(),
        error(
            429,
            "RESOURCE_EXHAUSTED",
            "x",
            quota("SomethingPerHour", None),
        ),
    ] {
        for attempts in [0, 1, 2] {
            let verdict = v.judge(429, &body, attempts, None, NOW);
            assert_eq!(penalty_ms(&verdict), Some(60_000), "{verdict:?}");
        }
    }
}

#[test]
fn a_server_failure_is_retried_once_and_then_the_account_sits_out_a_minute() {
    let v = Verdicts::new();
    for (status, body) in [
        (500, fixture(4)),
        (503, fixture(5)),
        (502, b"bad gateway".to_vec()),
        (504, b"".to_vec()),
    ] {
        assert!(
            matches!(v.judge(status, &body, 0, None, NOW), Verdict::RetrySame { after_ms } if (1_000..=2_000).contains(&after_ms)),
            "{status}"
        );
        let second = v.judge(status, &body, 1, None, NOW);
        assert_eq!(penalty_ms(&second), Some(60_000), "{status}: {second:?}");
    }
    // No answer at all follows the same road.
    let headers = HeaderMap::new();
    assert!(matches!(
        classify_with(
            &headers,
            0,
            None,
            Some("connection reset"),
            false,
            0,
            None,
            NOW
        ),
        Verdict::RetrySame { .. }
    ));
    let (penalty, why) = next_of(classify_with(
        &headers,
        0,
        None,
        Some("connection reset"),
        false,
        1,
        None,
        NOW,
    ));
    assert_eq!(penalty.map(|p| p.for_ms), Some(Some(60_000)));
    assert!(why.contains("connection reset"), "{why}");
}

#[test]
fn a_bad_request_is_surfaced_so_claude_code_can_react() {
    let v = Verdicts::new();
    let too_long = error(
        400,
        "INVALID_ARGUMENT",
        "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
        json!([]),
    );
    let bad_schema = error(
        400,
        "INVALID_ARGUMENT",
        "Invalid JSON payload received. Unknown name \"x\"",
        json!([]),
    );
    for body in [too_long, bad_schema] {
        assert_eq!(v.judge(400, &body, 0, None, NOW), Verdict::Surface);
    }
    for status in [413, 422, 409, 418] {
        assert_eq!(
            v.judge(status, b"{}", 0, None, NOW),
            Verdict::Surface,
            "{status}"
        );
    }
}

#[test]
fn a_model_google_does_not_offer_moves_on_and_a_precondition_failure_takes_the_account_out() {
    let v = Verdicts::new();
    let missing = error(404, "NOT_FOUND", "models/gemini-9 is not found", json!([]));
    let (penalty, _) = next_of(v.judge(404, &missing, 0, Some(Tier::T2), NOW));
    assert_eq!(penalty.unwrap().scope, PenaltyScope::Tiers(vec![Tier::T2]));
    assert_eq!(
        v.judge(404, &missing, 0, None, NOW),
        Verdict::Next {
            penalty: None,
            why: "does not offer that model (answered 404 NOT_FOUND: models/gemini-9 is not found)"
                .to_owned()
        }
    );
    let region = error(
        400,
        "FAILED_PRECONDITION",
        "User location is not supported for the API use.",
        json!([]),
    );
    assert_eq!(
        penalty_ms(&v.judge(400, &region, 0, None, NOW)),
        Some(COOLDOWN_CAP_MS)
    );
}

#[test]
fn once_bytes_have_streamed_nothing_is_retried_or_handed_off() {
    let headers = HeaderMap::new();
    let judge = |status, error: Option<&str>| {
        classify_with(&headers, status, Some(b"{}"), error, true, 0, None, NOW)
    };
    assert_eq!(judge(200, None), Verdict::Serve);
    for status in [400, 403, 429, 500, 503, 0] {
        assert_eq!(judge(status, None), Verdict::Surface, "{status}");
    }
    assert_eq!(judge(0, Some("stream reset")), Verdict::Surface);
}

#[test]
fn no_reply_is_ever_retried_twice_and_no_penalty_but_the_days_outlasts_the_cap() {
    let v = Verdicts::new();
    let mut bodies: Vec<Vec<u8>> = (0..6).map(fixture).collect();
    bodies.push(b"not json".to_vec());
    for status in [400, 401, 402, 403, 404, 429, 500, 502, 503, 504, 529] {
        for body in &bodies {
            for attempts in [1, 2, 5] {
                let verdict = v.judge(status, body, attempts, Some(Tier::T3), NOW);
                assert!(
                    !matches!(verdict, Verdict::RetrySame { .. }),
                    "{status} #{attempts}: {verdict:?}"
                );
                if !String::from_utf8_lossy(body).contains("PerDay") {
                    assert!(
                        penalty_ms(&verdict).is_none_or(|ms| ms <= COOLDOWN_CAP_MS),
                        "{status}: {verdict:?}"
                    );
                }
            }
        }
    }
    let _ = account(0);
}

#[test]
fn the_first_429_confirms_a_free_tier_from_its_quota_ids() {
    assert!(verdict::Facts::of(Some(&fixture(2))).free_tier());
    let paid = error(
        429,
        "RESOURCE_EXHAUSTED",
        "x",
        quota("GenerateRequestsPerMinutePerProjectPerModel", None),
    );
    assert!(!verdict::Facts::of(Some(&paid)).free_tier());
}

// ---------------------------------------------------------------------------------------
// Window and rule hooks the router will call.

#[test]
fn the_router_s_two_entry_points_are_the_drivers_own() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = crate::router::ledger::path_of(dir.path(), 1_797_883_200_000);
    std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    std::fs::write(
        &ledger,
        format!(
            "{}\n",
            json!({"at": 1_797_883_200_000_u64 - 5_000, "kind": "google", "account": "g1", "status": 200, "model": "gemini-4-neon", "usage": {"input": 1, "output": 1}})
        ),
    )
    .unwrap();
    let of = Counted {
        provider: ProviderId::Google,
        account: "g1",
    };
    let limits = Limits::from_declared(&json!({"requestsPerMinute": 4}), Plan::Free);
    let windows = Counter::default().windows(dir.path(), of, limits, &prices::cost_usd, NOW);
    assert_eq!(windows.len(), 1);
    assert!((windows[0].pct - 25.0).abs() < 1e-9);
    assert!(takes(
        &json!({"messages": [{"role": "user", "content": "hi"}]}),
        &Billing::Free
    ));
}
