//! The order of targets for research subagents on a machine with a harness login and two
//! Google profiles (one free, one metered), beside today's five Anthropic accounts, Z.ai and a
//! local server (the machine of `routing_golden`). Recorded in
//! `goldens/router/routing-order.research.txt`; `routing-order.txt` is untouched by it: with no
//! harness login and no Google profile every row there is what it was.
//!
//! Re-record with `ZC_RECORD=1`.

use super::routing_golden::{REQUESTS, class_named, machine};
use crate::accounts::store::{credentials_file, key_home};
use crate::model::registry::Registry;
use crate::model::roles::{Role, Settings};
use crate::model::route_table::{AnthropicMode, RouteTable};
use crate::model::tiers::Tier;
use crate::providers::body::Body;
use crate::providers::catalog::entry;
use crate::router::machine::Machine;
use crate::router::select::{Ask, Penalties, Picker};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/router/routing-order.research.txt"
);

/// The roles machine of the golden, plus: a harness login `agy1`, `gfree` (a free Google key)
/// and `gpaid` (a metered one), each holding researcher, their models as a key lists them.
fn research_machine(dir: &std::path::Path, agy_room: bool) -> Machine {
    let machine = machine(dir, true);
    let home = crate::model::paths::Home::at(dir);
    let mut registry: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.registry()).unwrap()).unwrap();
    registry["profiles"]["gfree"] = serde_json::json!({ "name": "gfree", "provider": "google",
        "identity": "google:free-proj-1", "roles": ["researcher"],
        "limits": { "plan": "free", "requestsPerDay": 250 } });
    registry["profiles"]["gpaid"] = serde_json::json!({ "name": "gpaid", "provider": "google",
        "identity": "google:paid-proj-1", "roles": ["researcher"],
        "limits": { "plan": "metered", "dailyBudgetUsd": 5, "requestsPerDay": 1000 } });
    std::fs::write(home.registry(), registry.to_string()).unwrap();
    // Without its key an account counts as signed out.
    let (registry, _) = Registry::read(&home.registry(), std::path::Path::new("/"));
    for name in ["gfree", "gpaid"] {
        let at = credentials_file(&key_home(&home, &registry, name).0);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, r#"{"apiKey":"k"}"#).unwrap();
    }
    std::fs::create_dir_all(dir.join("harness")).unwrap();
    std::fs::write(
        dir.join("harness").join("logins.json"),
        serde_json::json!({ "logins": [{ "agent": "agy", "profile": "agy1", "root": dir.join("agy1"), "plan": "ultra" }] })
            .to_string(),
    )
    .unwrap();
    for name in ["gfree", "gpaid"] {
        machine.set_account_models(
            name,
            ["gemini-4-neon", "gemini-4-hydrogen"]
                .iter()
                .map(|id| entry(id, None))
                .collect(),
        );
    }
    machine.set_harness_room("agy1", agy_room);
    machine
}

fn plain() -> Body {
    Body::from(
        &serde_json::json!({ "messages": [{ "role": "user", "content": "What changed in the Rust 2024 edition?" }] }),
    )
}

fn repository() -> Body {
    Body::from(&serde_json::json!({ "messages": [
        { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "Read", "input": {} }] },
        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "fn main() {}" }] },
    ] }))
}

fn lines(name: &str, mode: AnthropicMode, agy_room: bool) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let machine = research_machine(dir.path(), agy_room);
    let snapshot = machine.snapshot();
    let table = RouteTable {
        anthropic: mode,
        ..RouteTable::default()
    };
    let now_ms = crate::model::time::now_ms().unsigned_abs();
    let (plain, repository) = (plain(), repository());
    let settings = Settings::default();
    let order = |label: String, tier: Tier, role: Option<Role>, body: Option<&Body>| {
        let mut penalties = Penalties::default();
        penalties.penalise(
            "a3",
            Some(3_600_000),
            "golden",
            now_ms,
            Some(Tier::T3),
            None,
        );
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms,
        };
        let ask = Ask {
            tier,
            session_profile: Some("a1"),
            native: false,
            wanted: None,
            needs_tools: true,
            prompt_tokens: 1000,
            max_tokens: 4096,
            role,
            body,
        };
        let targets: Vec<String> = picker
            .choose(&ask, &[], None)
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect();
        format!("{name} {label}: {}", targets.join(" "))
    };
    let mut out: Vec<String> = REQUESTS
        .iter()
        .map(|(label, tier)| order((*label).to_owned(), *tier, None, None))
        .collect();
    for (agent, at) in [
        ("Explore", "haiku"),
        ("Explore", "sonnet"),
        ("Plan", "sonnet"),
        ("general-purpose", "sonnet"),
    ] {
        let role = Some(settings.role_of_agent(agent));
        for (what, body) in [("documentation", &plain), ("repository", &repository)] {
            out.push(order(
                format!("subagent {agent} @{at} {what}"),
                class_named(at),
                role,
                Some(body),
            ));
        }
    }
    out
}

#[test]
fn the_order_with_a_harness_login_and_google_profiles_is_the_recorded_one() {
    let mut all = Vec::new();
    all.extend(lines("research/balanced/a1", AnthropicMode::Balanced, true));
    all.extend(lines("research/sticky/a1", AnthropicMode::Sticky, true));
    all.extend(lines(
        "research-no-room/balanced/a1",
        AnthropicMode::Balanced,
        false,
    ));
    let text = all.join("\n") + "\n";
    if std::env::var_os("ZC_RECORD").is_some() {
        std::fs::write(GOLDEN, &text).unwrap();
    }
    assert_eq!(text, std::fs::read_to_string(GOLDEN).unwrap());
}

#[test]
fn only_research_subagents_see_the_new_targets() {
    for line in lines("x", AnthropicMode::Balanced, true) {
        let (label, targets) = line.split_once(": ").unwrap();
        let research = label.contains("Explore") || label.contains("Plan");
        let new = targets.contains("harness:") || targets.contains("google:");
        assert_eq!(new, research && !label.ends_with("fable"), "{line}");
    }
}
