//! The router's classifier and ledger rows against what Node's own code
//! produced for the same inputs (rust/goldens/router).

use crate::model::tiers::{Tier, Tiers};
use crate::router::classify::Request;
use crate::router::ledger::{self, Row, Usage};
use http::{HeaderMap, HeaderValue};
use serde_json::Value;

#[test]
fn classifies_and_keys_requests_as_node_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/router/classify.json"
    )))
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.append(
        "anthropic-beta",
        HeaderValue::from_static("oauth-2025-04-20, x"),
    );
    headers.append(
        "anthropic-beta",
        HeaderValue::from_static("x,oauth-2025-04-20, ,y"),
    );
    let tiers = Tiers::built_in();
    for case in &cases {
        let request = Request::read(
            Some(&crate::providers::body::Body::from(&case["body"])),
            &headers,
            &tiers,
        );
        let strings = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        // Node recorded the Claude family word; the family is the anchor of one tier, and a
        // model Node called `unknown` is the tier the table gives it, else T2.
        let expected = match case["klass"].as_str().unwrap() {
            "unknown" => tiers.of(&request.normalized).unwrap_or(Tier::T2),
            family => Tier::of_claude_family(family).unwrap(),
        };
        assert_eq!(request.tier, expected, "{}", case["body"]);
        assert_eq!(request.normalized, case["normalized"].as_str().unwrap());
        assert_eq!(request.one_million, case["oneMillion"].as_bool().unwrap());
        assert_eq!(request.betas, strings(&case["betas"]));
        assert_eq!(request.tool_names, strings(&case["toolNames"]));
        assert_eq!(
            request.conversation_key(),
            case["key"].as_str().unwrap(),
            "key for {}",
            case["body"]
        );
        assert_eq!(request.cache_ttl_ms, case["cacheTtlMs"].as_u64().unwrap());
    }
}

/// The handler's row from the entry Node's `record()` was given (ms rounded, as `record()` does).
fn row_from(entry: &Value) -> Row {
    let text = |f: &str| entry.get(f).and_then(Value::as_str).map(str::to_owned);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ms = entry
        .get("ms")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .round() as u64;
    Row {
        at: entry["at"].as_u64().unwrap(),
        tier: text("tier").unwrap_or_else(|| "unknown".into()),
        target: text("target"),
        via: text("via"),
        kind: text("kind"),
        session: text("session"),
        account: text("account"),
        attempts: entry.get("attempts").and_then(Value::as_u64).unwrap_or(1),
        model: text("model"),
        status: u16::try_from(entry.get("status").and_then(Value::as_u64).unwrap_or(0)).unwrap(),
        ms,
        usage: entry.get("usage").map(|u| Usage {
            input: u["input"].as_u64().unwrap(),
            output: u["output"].as_u64().unwrap(),
            cache_read: u["cacheRead"].as_u64().unwrap(),
            cache_creation: u["cacheCreation"].as_u64().unwrap(),
            cache_hour: 0,
        }),
        error: text("error"),
        moved: entry.get("moved") == Some(&Value::Bool(true)),
        cross_org: entry.get("crossOrg") == Some(&Value::Bool(true)),
        dropped: entry.get("dropped").and_then(Value::as_u64).unwrap_or(0),
        command_check: entry.get("commandCheck") == Some(&Value::Bool(true)),
        unchecked: entry.get("unchecked") == Some(&Value::Bool(true)),
        agent: text("agent"),
        role: text("role"),
        request: text("request"),
        ..Row::default()
    }
}

#[test]
fn writes_ledger_lines_as_node_does() {
    let entries: Vec<Value> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/router/ledger-input.json"
    )))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for entry in &entries {
        ledger::append(dir.path(), &row_from(entry));
    }
    let ours = std::fs::read_to_string(ledger::path_of(dir.path(), 1)).unwrap();
    assert_eq!(
        ours,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/router/ledger.jsonl"
        ))
    );
    let recent: Vec<Value> = ledger::newest_first(dir.path()).take(2).collect();
    assert_eq!(
        recent
            .iter()
            .map(|r| r["at"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [4, 3],
        "newest first"
    );
}

#[test]
fn decides_every_failure_as_node_does() {
    use crate::providers::{Burst, PenaltyScope, ProviderId, Reply, Verdict, driver};
    let golden: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/router/retry.json"
    )))
    .unwrap();
    #[allow(clippy::cast_precision_loss)]
    let now = golden["now"].as_u64().unwrap() as f64;
    let headers_of = |given: &Value| {
        let mut out = HeaderMap::new();
        for (name, value) in given.as_object().into_iter().flatten() {
            out.insert(
                http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
            );
        }
        out
    };
    for case in golden["decided"].as_array().unwrap() {
        let input = &case["input"];
        let node = &case["decision"];
        let headers = headers_of(&input["headers"]);
        let status = u16::try_from(input["status"].as_u64().unwrap()).unwrap();
        let reply = Reply {
            status,
            headers: &headers,
            body: input["bodyText"].as_str().map(str::as_bytes),
            error: input["error"].as_str(),
            streamed: false,
            now_ms: now,
            attempts: input["sameTargetAttempts"].as_u64().unwrap_or(0),
            burst: Burst::default(),
            tier: Some(crate::model::tiers::Tier::T2),
            jitter: 0.5,
        };
        let label = format!("{input}");
        let ours = driver(ProviderId::Anthropic).classify(&reply);
        // A refused token (401) is Reauth since db097f8: the attempt loop reads the login afresh
        // once, which is what Node's first-try "re-reading it once" was (attempts.rs proves the
        // loop). Every other decision is Node's.
        if status == 401 && reply.error.is_none() {
            assert_eq!(ours, Verdict::Reauth, "{label}");
            continue;
        }
        let (action, wait, penalty, why) = match &ours {
            Verdict::Serve => ("serve", 0, None, None),
            Verdict::Surface => ("surface", 0, None, None),
            Verdict::RetrySame { after_ms } => ("retry-same", *after_ms, None, None),
            Verdict::Reauth => unreachable!("only a 401 is refused"),
            Verdict::Next { penalty, why } => ("next-target", 0, penalty.as_ref(), Some(why)),
        };
        assert_eq!(action, node["action"], "{label}");
        assert_eq!(wait, node["waitMs"].as_u64().unwrap(), "{label}");
        assert_eq!(
            penalty.is_some(),
            node["penalise"].as_bool().unwrap(),
            "{label}"
        );
        assert_eq!(
            penalty.and_then(|p| p.for_ms),
            node["penaltyMs"].as_u64(),
            "{label}"
        );
        let scope = penalty.map(|p| match p.scope {
            PenaltyScope::Tiers(_) => "model",
            PenaltyScope::Account => "account",
        });
        // Node leaves the scope unset where no window is named; the account is what sits out.
        assert_eq!(
            scope.filter(|s| *s == "model"),
            node["scope"].as_str().filter(|s| *s == "model"),
            "{label}"
        );
        if let Some(why) = why {
            assert_eq!(why, node["why"].as_str().unwrap(), "{label}");
        }
    }
    for case in golden["observed"].as_array().unwrap() {
        let windows = driver(ProviderId::Anthropic).observe(&headers_of(&case["headers"]), now);
        let Some(node) = case.get("quota") else {
            assert_eq!(windows, Vec::new());
            continue;
        };
        let window = |name: &str| windows.iter().find(|w| w.name == name).unwrap();
        for (name, key) in [("fiveHour", "fiveHour"), ("weekly", "weekly")] {
            let ours = window(name);
            assert!((ours.pct - node[key]["pct"].as_f64().unwrap()).abs() < 1e-9);
            assert_eq!(
                ours.resets_at_ms.map(crate::model::time::iso_js).as_deref(),
                node[key]["resetsAt"].as_str()
            );
        }
    }
}
