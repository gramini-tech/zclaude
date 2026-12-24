//! The drivers against the goldens the code before the port recorded: every upstream request
//! (URL, headers, body) and every verdict, byte for byte.

use bytes::Bytes;
use http::HeaderMap;
use serde_json::{Value, json};

use super::golden::{
    DecisionCase, Kind, NOW_MS, WireCase, bases, decision_cases, header_map, render, wire_cases,
};
use super::{Burst, Credential, Outbound, PenaltyScope, ProviderId, Reply, Verdict, driver};
use crate::model::tiers::Tier;
use crate::router::attempt::{REFUSED_LOGIN_MS, after_refused_login};
use crate::router::classify::Request;

fn golden(name: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("goldens/providers")
            .join(name),
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn upstream_of(case: &WireCase) -> Value {
    let (base, zai_base, local_base, token, key) = bases();
    let incoming = header_map(&case.headers);
    let raw = Bytes::from(case.body.clone());
    let parsed = crate::providers::body::Body::read(raw.clone());
    let request = Request::read(
        parsed.as_ref(),
        &incoming,
        &crate::model::tiers::Tiers::built_in(),
    );
    let (id, credential, endpoint, model) = match case.kind {
        Kind::Session => (
            ProviderId::Anthropic,
            Credential::Session,
            base,
            request.normalized.clone(),
        ),
        Kind::Account => (
            ProviderId::Anthropic,
            Credential::Secret(token.into()),
            base,
            case.pinned
                .map_or_else(|| request.normalized.clone(), str::to_owned),
        ),
        Kind::Zai => (
            ProviderId::Zai,
            Credential::Secret(key.into()),
            zai_base,
            case.resolved.to_owned(),
        ),
        Kind::Local => (
            ProviderId::Local,
            Credential::None,
            local_base,
            case.resolved.to_owned(),
        ),
    };
    let access = crate::providers::Access::new(Some(endpoint), credential);
    let out = Outbound {
        method: &case.method,
        path_and_query: case.path,
        headers: &incoming,
        body: parsed.as_ref(),
        raw_body: &raw,
        account: "roomy",
        access: &access,
        model: &model,
        one_million: request.one_million,
    };
    let up = driver(id).prepare(&out).unwrap();
    render(&up.url, &up.headers, &up.body)
}

#[test]
fn every_upstream_request_is_byte_for_byte_what_the_router_sent_before() {
    let golden = golden("wire.json");
    let cases = wire_cases();
    assert_eq!(golden.len(), cases.len());
    for (case, recorded) in cases.iter().zip(&golden) {
        assert_eq!(recorded["case"], case.name);
        assert_eq!(upstream_of(case), recorded["upstream"], "{}", case.name);
    }
}

/// A verdict in the golden's words. A verdict that carries no reason (serve, surface, retry) is
/// compared without the reason the old decision gave it: nothing reads it.
fn verdict_json(verdict: &Verdict) -> Value {
    let (action, wait, penalty, why) = match verdict {
        Verdict::Serve => ("serve", 0, None, None),
        Verdict::Surface => ("surface", 0, None, None),
        Verdict::RetrySame { after_ms } => ("retry-same", *after_ms, None, None),
        Verdict::Reauth => ("reauth", 0, None, None),
        Verdict::Next { penalty, why } => ("next-target", 0, penalty.as_ref(), Some(why)),
    };
    json!({
        "action": action,
        "wait_ms": wait,
        "penalise": penalty.is_some(),
        "penalty_ms": penalty.and_then(|p| p.for_ms),
        "scope": penalty.and_then(|p| matches!(p.scope, PenaltyScope::Tiers(_)).then_some("model")),
        "why": why,
    })
}

/// The recorded decision, scope reduced to what a verdict can say (a penalty on a model's
/// tier, or on the account), and the reason dropped where the verdict has none.
fn recorded_json(decision: &Value) -> Value {
    let action = decision["action"].as_str().unwrap();
    let mut out = decision.clone();
    out["scope"] = (decision["scope"] == "model")
        .then(|| json!("model"))
        .into();
    if action != "next-target" {
        out["why"] = Value::Null;
    }
    out
}

fn reply_for<'a>(case: &'a DecisionCase, headers: &'a HeaderMap, tier: Option<Tier>) -> Reply<'a> {
    Reply {
        status: case.status,
        headers,
        body: Some(case.body.as_bytes()),
        error: case.error,
        streamed: false,
        now_ms: NOW_MS,
        attempts: case.attempts,
        burst: Burst::default(),
        tier,
        jitter: 0.5,
    }
}

#[test]
fn every_failure_is_decided_as_the_router_decided_it_before() {
    let golden = golden("decisions.json");
    let cases = decision_cases();
    assert_eq!(golden.len(), cases.len());
    for (case, recorded) in cases.iter().zip(&golden) {
        assert_eq!(recorded["case"], case.name);
        let headers = header_map(&case.headers);
        let reply = reply_for(case, &headers, Some(Tier::T2));
        for (name, id) in [
            ("anthropic", ProviderId::Anthropic),
            ("zai", ProviderId::Zai),
            ("local", ProviderId::Local),
        ] {
            let verdict = driver(id).classify(&reply);
            let want = &recorded[name];
            if want.get("reauth").is_some() {
                assert_eq!(verdict, Verdict::Reauth, "{} ({name})", case.name);
                for (flag, replaced) in [("renewed", true), ("no newer login", false)] {
                    assert_eq!(
                        verdict_json(&after_refused_login(replaced, REFUSED_LOGIN_MS)),
                        recorded_json(&want["reauth"][flag]),
                        "{} ({name}, {flag})",
                        case.name
                    );
                }
                continue;
            }
            assert_eq!(
                verdict_json(&verdict),
                recorded_json(want),
                "{} ({name})",
                case.name
            );
        }
    }
}
