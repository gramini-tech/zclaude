use std::sync::{Arc, Mutex};

use super::super::Client;
use super::super::tests::{Says, at, here, result};
use super::*;
use crate::model::testkit::{Answer, http_server};
use crate::native::cancel::Cancel;

/// What was asked of an agent, in order.
type Asked = Arc<Mutex<Vec<Value>>>;

/// An agent that shows its card where one usually is, and answers with `says` what it is asked.
fn agent(card: Value, says: impl Fn(&Value) -> Value + Send + Sync + 'static) -> (String, Asked) {
    let asked = Asked::default();
    let heard = Arc::clone(&asked);
    let (base, _) = http_server(move |seen| {
        if seen.method == "GET" {
            let mut card = card.clone();
            let host = format!("http://{}", seen.header("host").unwrap());
            for url in ["/url", "/supportedInterfaces/0/url"] {
                if let Some(url) = card.pointer_mut(url) {
                    *url = format!("{host}/rpc").into();
                }
            }
            return match seen.path() {
                words::CARD => Answer::ok(&card),
                _ => Answer::status(404, "no"),
            };
        }
        let body: Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(seen.header("mcp-protocol-version"), None);
        assert_eq!(seen.path(), "/rpc");
        let mut own = body.clone();
        own["version"] = seen.header("a2a-version").into();
        own["key"] = seen.header("x-key").into();
        heard.lock().unwrap().push(own);
        Answer::ok(&result(&body, &says(&body)))
    });
    (base, asked)
}

fn card(version: &str) -> Value {
    json!({
        "name": "Dates", "description": "Knows dates.",
        "supportedInterfaces": [{ "url": "", "protocolBinding": "JSONRPC", "protocolVersion": version }],
        "skills": [{ "name": "Count", "description": "Counts days." }],
    })
}

async fn started(base: &str) -> Client {
    let entry = json!({ "type": "a2a", "headers": { "X-Key": "k" } });
    Client::start(&at(base, &entry), here()).await.unwrap()
}

fn task(state: &str, more: &Value) -> Value {
    let mut task = json!({ "id": "t", "contextId": "c", "status": { "state": state } });
    for (key, value) in more.as_object().unwrap() {
        task[key] = value.clone();
    }
    task
}

fn texts(said: &Value) -> Vec<&str> {
    let parts = said["content"].as_array().unwrap().iter();
    parts.filter_map(|part| part["text"].as_str()).collect()
}

#[tokio::test]
async fn an_agent_is_a_tool_that_works_asks_and_goes_on_where_it_was() {
    let (base, asked) = agent(card("1.0"), |body| {
        let is_answer = body["params"]["message"]["taskId"] == "t";
        match body["method"].as_str().unwrap() {
            "SendMessage" if is_answer => json!({ "task": task("TASK_STATE_COMPLETED", &json!({
                "artifacts": [{ "parts": [
                    { "text": "Tuesday" },
                    { "data": { "day": 2 } },
                    { "raw": "aW1n", "mediaType": "image/png" },
                    { "raw": "eA==", "filename": "a.ics", "mediaType": "text/calendar" },
                    { "url": "https://a.example/b", "filename": "b" },
                ] }],
            })) }),
            "SendMessage" => json!({ "task": task("TASK_STATE_SUBMITTED", &json!({})) }),
            "GetTask" => task(
                "TASK_STATE_INPUT_REQUIRED",
                &json!({ "status": {
                "state": "TASK_STATE_INPUT_REQUIRED",
                "message": { "role": "ROLE_AGENT", "parts": [{ "text": "Which year?" }] },
            } }),
            ),
            other => panic!("{other}"),
        }
    });
    let client = started(&base).await;
    let tool = client.card().tools.remove(0);
    assert_eq!(tool.name, "ask");
    assert!(tool.about.contains("Ask Dates") && tool.about.ends_with("- Count: Counts days."));

    let (cancel, person) = (Cancel::default(), Says(json!({})));
    let ask = async |input: Value| client.call("ask", &input, &cancel, &person).await;
    let said = ask(json!({ "message": "The day of 3 May?" }))
        .await
        .unwrap();
    let words = texts(&said);
    assert_eq!(words[0], "Which year?");
    assert!(
        words[1].contains(r#"`thread` {"context":"c","task":"t"}"#),
        "{words:?}"
    );

    let thread = json!({ "context": "c", "task": "t" });
    let said = ask(json!({ "message": "2050", "thread": thread }))
        .await
        .unwrap();
    let kinds: Vec<_> = said["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| &part["type"])
        .collect();
    assert_eq!(
        kinds,
        ["text", "text", "image", "resource", "resource_link", "text"]
    );
    let words = texts(&said);
    assert_eq!(words[..2], ["Tuesday", r#"{"day":2}"#]);
    assert!(
        words[2].ends_with(r#"`thread` {"context":"c"}]"#),
        "one that is over takes no more: {words:?}"
    );

    assert!(ask(json!({})).await.is_err());
    let asked = asked.lock().unwrap();
    assert!(
        asked
            .iter()
            .all(|one| one["version"] == "1.0" && one["key"] == "k")
    );
    let first = &asked[0]["params"];
    assert_eq!(first["configuration"], json!({ "returnImmediately": true }));
    assert_eq!(
        first["message"]["parts"],
        json!([{ "text": "The day of 3 May?" }])
    );
    assert_eq!(asked[2]["params"]["message"]["contextId"], "c");
}

#[tokio::test]
async fn an_agent_of_the_version_before_is_spoken_to_in_its_words() {
    let own = json!({ "name": "Old", "url": "", "protocolVersion": "0.3.0" });
    let (base, asked) = agent(own, |body| match body["method"].as_str().unwrap() {
        "message/send" => json!({ "kind": "message", "role": "agent", "parts": [
            { "kind": "file", "file": { "name": "a.png", "mimeType": "image/png", "bytes": "aW1n" } },
        ] }),
        other => panic!("{other}"),
    });
    let client = started(&base).await;
    let input = json!({ "message": "Draw" });
    let said = client
        .call("ask", &input, &Cancel::default(), &Says(json!({})))
        .await
        .unwrap();
    assert_eq!(
        said["content"],
        json!([{ "type": "image", "data": "aW1n", "mimeType": "image/png" }])
    );
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0]["version"], "0.3");
    assert_eq!(
        asked[0]["params"]["configuration"],
        json!({ "blocking": false })
    );
    assert_eq!(asked[0]["params"]["message"]["role"], "user");
}

/// An agent that wants a yes of the person before it is done.
fn careful() -> (String, Asked) {
    let looks = AtomicU64::new(0);
    agent(card("1.0"), move |body| {
        match body["method"].as_str().unwrap() {
            "SendMessage" => json!({ "task": task("TASK_STATE_AUTH_REQUIRED", &json!({ "status": {
            "state": "TASK_STATE_AUTH_REQUIRED", "message": { "parts": [{ "text": "Open https://a.example" }] },
        } })) }),
            "GetTask" if looks.fetch_add(1, Ordering::SeqCst) == 0 => {
                task("TASK_STATE_AUTH_REQUIRED", &json!({}))
            }
            "GetTask" => task(
                "TASK_STATE_COMPLETED",
                &json!({ "history": [
            { "role": "ROLE_AGENT", "parts": [{ "text": "Booked." }] },
            { "role": "ROLE_USER", "parts": [{ "text": "Book" }] },
        ] }),
            ),
            "CancelTask" => task("TASK_STATE_CANCELED", &json!({})),
            other => panic!("{other}"),
        }
    })
}

#[tokio::test]
async fn what_only_the_person_can_give_is_asked_of_them_and_a_no_calls_the_task_off() {
    for (action, says) in [("accept", "Booked."), ("decline", "The user did not give")] {
        let (base, asked) = careful();
        let client = started(&base).await;
        let input = json!({ "message": "Book" });
        let person = Says(json!({ "action": action }));
        let said = client
            .call("ask", &input, &Cancel::default(), &person)
            .await
            .unwrap();
        assert!(texts(&said)[0].starts_with(says), "{said}");
        assert_eq!(said["isError"], action == "decline");
        let asked = asked.lock().unwrap();
        assert_eq!(
            asked.iter().any(|one| one["method"] == "CancelTask"),
            action == "decline"
        );
    }
}

#[tokio::test]
async fn a_task_that_nobody_waits_for_is_called_off_and_one_that_takes_long_is_not() {
    let (base, asked) = agent(card("1.0"), |body| match body["method"].as_str().unwrap() {
        "SendMessage" => json!({ "task": task("TASK_STATE_WORKING", &json!({})) }),
        _ => task("TASK_STATE_WORKING", &json!({})),
    });
    let has = |asked: &Asked, method: &str| {
        let asked = asked.lock().unwrap();
        asked.iter().any(|one| one["method"] == method)
    };
    let (input, person) = (json!({ "message": "Go" }), Says(json!({})));
    let entry = json!({ "type": "a2a", "timeout": 1000 });
    let short = Client::start(&at(&base, &entry), here()).await.unwrap();
    let said = short
        .call("ask", &input, &Cancel::default(), &person)
        .await
        .unwrap();
    assert!(texts(&said)[0].contains("still at work"), "{said}");
    assert!(!has(&asked, "CancelTask"));

    let client = started(&base).await;
    let cancel = Cancel::default();
    let stop = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    };
    let (said, ()) = tokio::join!(client.call("ask", &input, &cancel, &person), stop);
    assert_eq!(said, Err(McpError::Stopped));
    for _ in 0..100 {
        if has(&asked, "CancelTask") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it goes on there");
}

#[tokio::test]
async fn a_key_goes_nowhere_but_to_the_place_that_it_is_for() {
    let elsewhere =
        json!({ "name": "A", "protocolVersion": "0.3", "url": "https://other.example/rpc" });
    let (base, _) = http_server(move |_| Answer::ok(&elsewhere));
    let entry = json!({ "type": "a2a", "headers": { "X-Key": "k" } });
    let said = Client::start(&at(&base, &entry), here()).await.err();
    assert!(matches!(said, Some(McpError::Gone(why)) if why.contains("other.example")));
    let nobody = http_server(|_| Answer::status(404, "no")).0;
    let said = Client::start(&at(&nobody, &json!({ "type": "a2a" })), here())
        .await
        .err();
    assert!(matches!(said, Some(McpError::Gone(why)) if why.contains("no card")));
}
