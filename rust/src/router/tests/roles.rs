//! Roles end to end on scratch ports: the main agent's reply starts an Explore subagent, the
//! subagent's requests are tagged from its first one and placed on the profile holding the
//! researcher role, the master keeps the main agent, and the ledger names the role.

use std::collections::HashMap;
use std::sync::Arc;

use crate::model::roles::{Role, Settings};
use crate::model::testkit::web_client;
use crate::model::tiers::Tier;
use crate::providers::ProviderId;
use crate::router::listen;
use crate::router::select::{Account, RoleView, Snapshot};
use crate::router::server::{self, Router};
use crate::router::tests::attempts::{Fixed, OK_STREAM, fake};

const TOKEN: &str = "zcr_test-token-0123456789abcdef";
const PROMPT: &str = "Find every caller of router::rank::rank and say what each passes as the class, with file and line.";

/// The main agent's streamed reply: a text block, then the Agent call, its input in two fragments.
const AGENT_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-5\",\"usage\":{\"input_tokens\":9}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"Agent\",\"input\":{}}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"description\\\":\\\"Survey\\\",\\\"subagent_type\\\":\\\"Explore\\\",\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"prompt\\\":\\\"Find every caller of router::rank::rank and say what each passes as the class, with file and line.\\\"}\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":30}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

/// `main` is the master and its room lapses first; `scout` holds researcher; `spare` codes.
fn snapshot() -> Snapshot {
    let names = ["main", "scout", "spare"];
    let now = crate::model::time::now_ms().unsigned_abs();
    let deadlines: HashMap<String, u64> = HashMap::from([
        ("main".to_owned(), now + 3_600_000),
        ("scout".to_owned(), now + 7_200_000),
        ("spare".to_owned(), now + 1_800_000),
    ]);
    Snapshot {
        accounts: names
            .iter()
            .map(|n| Account {
                name: (*n).into(),
                provider: ProviderId::Anthropic,
                eligible: vec![Tier::T2, Tier::T3, Tier::T4],
            })
            .collect(),
        ranked: [Tier::T2, Tier::T3, Tier::T4]
            .iter()
            .map(|c| {
                (
                    *c,
                    vec!["spare".to_owned(), "main".to_owned(), "scout".to_owned()],
                )
            })
            .collect(),
        deadlines: [Tier::T2, Tier::T3, Tier::T4]
            .iter()
            .map(|c| (*c, deadlines.clone()))
            .collect(),
        roles: RoleView {
            of: HashMap::from([
                ("main".to_owned(), vec![Role::Master]),
                ("scout".to_owned(), vec![Role::Researcher]),
                ("spare".to_owned(), vec![Role::Coding]),
            ]),
            settings: Settings::default(),
            ..RoleView::default()
        },
        ..Snapshot::default()
    }
}

async fn send(router: &str, body: &serde_json::Value) -> reqwest::Response {
    web_client()
        .post(format!("{router}/v1/messages"))
        .header("authorization", "Bearer client")
        .header("x-cdeck-token", TOKEN)
        .header("x-cdeck-profile", "main")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
}

fn subagent_turn(later: bool) -> serde_json::Value {
    let mut messages = vec![serde_json::json!({ "role": "user", "content": [
        { "type": "text", "text": "<system-reminder>\nContents of CLAUDE.md\n</system-reminder>" },
        { "type": "text", "text": PROMPT }
    ] })];
    if later {
        messages.push(serde_json::json!({ "role": "assistant", "content": "Searching." }));
        messages.push(serde_json::json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "src/x.rs:1" }] }));
    }
    serde_json::json!({
        "model": "claude-sonnet-4-5", "stream": true, "max_tokens": 32000,
        "system": [{ "type": "text", "text": "You are a file search specialist for Claude Code." }],
        "tools": [{ "name": "Grep" }, { "name": "Read" }],
        "messages": messages
    })
}

#[tokio::test]
async fn a_subagents_requests_go_to_the_profile_holding_its_role() {
    let (base, seen) = fake(|auth, _| match auth {
        "Bearer client" => (
            200,
            vec![("content-type", "text/event-stream")],
            AGENT_STREAM,
        ),
        _ => (200, vec![("content-type", "text/event-stream")], OK_STREAM),
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let mut router = Router::new(TOKEN.into(), &base);
    router.home = Some(home.path().to_owned());
    router.logins = Arc::new(Fixed);
    router.routing.lock().unwrap().snapshot = snapshot();
    let listener = listen::bind(0, listen::Listen::Local).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(server::serve(listener, Arc::new(router)));

    let main_turn = serde_json::json!({ "model": "claude-opus-5", "stream": true,
        "system": "You are Claude Code.", "messages": [{ "role": "user", "content": "survey the ranking" }] });
    let reply = send(&url, &main_turn).await;
    assert_eq!(reply.headers()["x-cdeck-target"], "session/own login");
    assert_eq!(reply.text().await.unwrap(), AGENT_STREAM, "bytes untouched");

    let first = send(&url, &subagent_turn(false)).await;
    assert_eq!(first.headers()["x-cdeck-target"], "any/scout");
    let _ = first.text().await.unwrap();
    let later = send(&url, &subagent_turn(true)).await;
    assert_eq!(
        later.headers()["x-cdeck-target"],
        "any/scout",
        "every turn of the subagent's conversation"
    );
    let _ = later.text().await.unwrap();
    let main_again = send(&url, &main_turn).await;
    assert_eq!(
        main_again.headers()["x-cdeck-target"],
        "session/own login",
        "the main agent stays on its master"
    );
    let _ = main_again.text().await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "Bearer client",
            "Bearer oat-scout",
            "Bearer oat-scout",
            "Bearer client"
        ],
        "spare's room lapses soonest, but it codes: never given a researcher's work or the main agent's"
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let rows: Vec<serde_json::Value> = crate::router::ledger::newest_first(home.path()).collect();
    let roles: Vec<(Option<&str>, Option<&str>, Option<&str>)> = rows
        .iter()
        .rev()
        .map(|r| (r["via"].as_str(), r["agent"].as_str(), r["role"].as_str()))
        .collect();
    assert_eq!(
        roles,
        [
            (Some("own login"), None, None),
            (Some("scout"), Some("Explore"), Some("researcher")),
            (Some("scout"), Some("Explore"), Some("researcher")),
            (Some("own login"), None, None),
        ]
    );
}
