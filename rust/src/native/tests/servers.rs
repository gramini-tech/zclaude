//! An MCP server in a session: the person signs in, calls up a prompt of it, points at what it
//! shows, and has it here or not.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const MENU: &str = "shop://menu";

/// A server that lets in whoever has the login that the daemon tells once the person is through.
fn shop(seen: &Seen) -> Answer {
    if seen.header("authorization") != Some("Bearer tea") {
        return Answer::status(401, "").with_header("www-authenticate", "Bearer");
    }
    let body: Value = serde_json::from_str(&seen.body).unwrap();
    let result = match body["method"].as_str().unwrap() {
        "server/discover" => json!({
            "supportedVersions": ["2026-07-28"],
            "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
        }),
        "tools/list" => json!({ "tools": [{ "name": "buy" }] }),
        "prompts/list" => {
            json!({ "prompts": [{ "name": "order", "arguments": [{ "name": "what" }] }] })
        }
        "prompts/get" => {
            let what = &body["params"]["arguments"]["what"];
            let text = format!("Order {} now.", what.as_str().unwrap());
            json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] })
        }
        "resources/read" => {
            assert_eq!(body["params"]["uri"], MENU);
            json!({ "contents": [{ "uri": MENU, "text": "green tea, black tea" }] })
        }
        other => panic!("{other}"),
    };
    Answer::ok(&json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
}

/// The daemon's part of a login: the person is through at the third look.
pub fn signed_in(seen: &Seen, looks: &AtomicUsize) -> Answer {
    let step: Value = serde_json::from_str(&seen.body).unwrap();
    let is_through = looks.load(Ordering::SeqCst) > 2;
    Answer::ok(&match step["step"].as_str().unwrap() {
        "token" => json!({ "token": is_through.then_some("tea") }),
        "look" if looks.fetch_add(1, Ordering::SeqCst) < 2 => {
            json!({ "flow": { "state": "waiting", "url": "https://sign.example/in" } })
        }
        "look" => json!({ "flow": { "state": "done", "result": { "ok": true } } }),
        "logout" => {
            looks.store(0, Ordering::SeqCst);
            json!({ "removed": ["file"] })
        }
        _ => json!({}),
    })
}

impl Rig {
    /// The answer to `text`, asked again until it holds `words`.
    async fn call_until(&mut self, text: &str, words: &str) {
        for _ in 0..200 {
            if self.call(text).await.contains(words) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{text} never says {words}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_signed_in_to_called_up_pointed_at_and_switched_off() {
    let (base, _) = http_server(shop);
    let list = json!({ "mcpServers": { "shop": { "url": format!("{base}/mcp") } } });
    let mut rig = Rig::with(&[("home/mcp.json", &list)], vec![]);
    rig.call_until("/mcp", "it needs a sign-in: /mcp login shop")
        .await;
    let page = rig.call("/mcp login shop").await;
    assert!(page.contains("https://sign.example/in"), "{page}");
    let through = "Signed in. shop runs, with 3 tools.";
    rig.until(|rig| rig.last_shown().contains(through)).await;

    rig.say("/mcp__shop__order green tea").await;
    let words = rig.last_words();
    assert!(words.contains("Order green tea now."), "{words}");
    rig.say("What is the cheapest on @shop:shop://menu?").await;
    let words = rig.last_words();
    assert!(words.contains("green tea, black tea"), "{words}");

    let off = rig.call("/mcp disable shop").await;
    assert!(off.contains("shop is off in this project"), "{off}");
    assert!(rig.call("/mcp").await.contains("No MCP server"));
    let on = rig.call("/mcp enable shop").await;
    assert!(on.contains("shop is there"), "{on}");
    let out = rig.call("/mcp logout shop").await;
    assert!(
        out.contains("Signed out. shop: it needs a sign-in"),
        "{out}"
    );
    rig.say("What is the weather?").await;
    let words = rig.last_words();
    assert!(words.contains("Say so to the user only where"), "{words}");
    for (line, holds) in [
        ("/mcp login", "/mcp takes"),
        ("/mcp login nobody", "There is no server nobody"),
        ("/mcp frob shop", "/mcp takes"),
    ] {
        let said = rig.call(line).await;
        assert!(said.contains(holds), "{line}: {said}");
    }
}
