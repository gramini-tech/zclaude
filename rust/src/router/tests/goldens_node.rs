//! The router's classifier and ledger rows against what Node's own code
//! produced for the same inputs (rust/goldens/node-writers.mjs).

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
    for case in &cases {
        let request = Request::read(Some(&case["body"]), &headers);
        let strings = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            request.klass,
            case["klass"].as_str().unwrap(),
            "{}",
            case["body"]
        );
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
        klass: text("klass").unwrap_or_else(|| "unknown".into()),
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
        }),
        error: text("error"),
        moved: entry.get("moved") == Some(&Value::Bool(true)),
        cross_org: entry.get("crossOrg") == Some(&Value::Bool(true)),
        dropped: entry.get("dropped").and_then(Value::as_u64).unwrap_or(0),
        command_check: entry.get("commandCheck") == Some(&Value::Bool(true)),
        unchecked: entry.get("unchecked") == Some(&Value::Bool(true)),
        agent: text("agent"),
        role: text("role"),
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
    let ours = std::fs::read_to_string(ledger::ledger_path(dir.path())).unwrap();
    assert_eq!(
        ours,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/router/ledger.jsonl"
        ))
    );
    let recent = ledger::read_recent(dir.path(), 2);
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
    use crate::router::retry::{self, Action, Burst, Outcome, Scope};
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
        let outcome = Outcome {
            status: u16::try_from(input["status"].as_u64().unwrap()).unwrap(),
            headers: &headers,
            body: input["bodyText"].as_str().unwrap_or(""),
            error: input["error"].as_str(),
            same_target_attempts: input["sameTargetAttempts"].as_u64().unwrap_or(0),
            burst: Burst::default(),
            now_ms: now,
        };
        let ours = retry::classify_failure(&outcome, || 0.5);
        let action = match ours.action {
            Action::Serve => "serve",
            Action::RetrySame => "retry-same",
            Action::NextTarget => "next-target",
            Action::Surface => "surface",
        };
        let scope = ours.scope.map(|s| {
            if s == Scope::Model {
                "model"
            } else {
                "account"
            }
        });
        let label = format!("{input}");
        assert_eq!(action, node["action"], "{label}");
        assert_eq!(ours.wait_ms, node["waitMs"].as_u64().unwrap(), "{label}");
        assert_eq!(
            ours.penalise,
            node["penalise"].as_bool().unwrap(),
            "{label}"
        );
        assert_eq!(ours.penalty_ms, node["penaltyMs"].as_u64(), "{label}");
        assert_eq!(scope, node["scope"].as_str(), "{label}");
        assert_eq!(ours.why, node["why"].as_str().unwrap(), "{label}");
    }
    for case in golden["observed"].as_array().unwrap() {
        let quota = retry::read_quota_headers(&headers_of(&case["headers"]), now);
        let Some(node) = case.get("quota") else {
            assert!(quota.is_none());
            continue;
        };
        let quota = quota.unwrap();
        let five = quota.five_hour.unwrap();
        assert!((five.pct - node["fiveHour"]["pct"].as_f64().unwrap()).abs() < 1e-9);
        assert_eq!(
            five.resets_at.as_deref(),
            node["fiveHour"]["resetsAt"].as_str()
        );
        let week = quota.weekly.unwrap();
        assert!((week.pct - node["weekly"]["pct"].as_f64().unwrap()).abs() < 1e-9);
        assert_eq!(
            week.resets_at.as_deref(),
            node["weekly"]["resetsAt"].as_str()
        );
    }
}
