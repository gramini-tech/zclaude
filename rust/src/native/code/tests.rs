//! A client against a server that is played here, message by message.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::client::Client;
use super::known::Known;
use super::{Code, Question, Was, marks, wire};
use crate::model::env::Env;
use crate::model::paths::Home;

/// How the server that is played says what is wrong.
#[derive(Clone, Copy, PartialEq)]
enum Says {
    WhenAsked,
    ByItself,
}

/// The errors of a text: each line with `bad` in it.
fn wrong(text: &str) -> Value {
    let bad = text.lines().enumerate().filter(|(_, l)| l.contains("bad"));
    let error = |(n, line): (usize, &str)| json!({ "message": line, "severity": 1, "range": { "start": { "line": n } } });
    bad.map(error).collect()
}

/// What a server answers that has one function, on all lines but the first.
fn answer(method: &str, says: Says, text: &str) -> Value {
    match method {
        "initialize" if says == Says::WhenAsked => {
            json!({ "capabilities": { "diagnosticProvider": { "workspaceDiagnostics": false } } })
        }
        "initialize" => json!({ "capabilities": {} }),
        "textDocument/documentSymbol" => json!([{ "name": "sell", "kind": 12,
            "range": { "start": { "line": 1 }, "end": { "line": 9 } } }]),
        "textDocument/diagnostic" => json!({ "kind": "full", "items": wrong(text) }),
        _ => Value::Null,
    }
}

/// All that it says to a message, with the text of the open file as it is from then on.
fn answers(message: &Value, says: Says, text: &mut String) -> Vec<Value> {
    let mut all = Vec::new();
    let about = &message["params"];
    let new = about.pointer("/textDocument/text");
    let new = new.or_else(|| about.pointer("/contentChanges/0/text"));
    if let Some(new) = new.and_then(Value::as_str) {
        new.clone_into(text);
        if says == Says::ByItself {
            let of = &about["textDocument"];
            all.push(
                json!({ "method": "textDocument/publishDiagnostics", "params": {
                "uri": of["uri"], "version": of["version"], "diagnostics": wrong(text) } }),
            );
        }
    }
    if let Some(id) = message.get("id") {
        let method = message["method"].as_str().unwrap_or_default();
        all.push(json!({ "id": id, "result": answer(method, says, text) }));
    }
    all
}

/// Play a server; every method that it hears comes out of the channel.
async fn play(says: Says, root: &Path) -> (Option<Client>, UnboundedReceiver<(String, Value)>) {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (say, to_say) = unbounded_channel::<Value>();
    let (heard, methods) = unbounded_channel();
    let (from, to) = tokio::io::split(theirs);
    tokio::spawn(wire::write(to_say, to));
    tokio::spawn(async move {
        let mut text = String::new();
        wire::each(from, |message| {
            for answer in answers(&message, says, &mut text) {
                let _ = say.send(answer);
            }
            let method = message["method"].as_str().unwrap_or_default().to_owned();
            let _ = heard.send((method, message["params"].clone()));
        })
        .await;
    });
    let known: Known = serde_json::from_value(json!({
        "command": "played", "extensionToLanguage": { ".go": "go" }, "settings": { "a": 1 },
    }))
    .unwrap();
    let (from, to) = tokio::io::split(ours);
    (Client::over(from, to, known, root).await, methods)
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::model::spelling::real(dir.path()).unwrap();
    std::fs::write(root.join("a.go"), "package a\nfunc sell() {\n}\n").unwrap();
    (dir, root)
}

fn all(methods: &mut UnboundedReceiver<(String, Value)>) -> Vec<String> {
    std::iter::from_fn(|| methods.try_recv().ok())
        .map(|(method, _)| method)
        .collect()
}

#[tokio::test]
async fn a_file_is_open_only_while_it_is_asked_about_and_asked_about_once() {
    let (_dir, root) = project();
    let (client, mut methods) = play(Says::WhenAsked, &root).await;
    let client = client.unwrap();
    let file = root.join("a.go");
    let parts = client.marks(&file).await.unwrap();
    assert_eq!(marks::around(&parts, 3), Some("sell"));
    client.marks(&file).await.unwrap();
    std::fs::write(&file, "package a\n\nfunc sell() {\n}\n").unwrap();
    client.marks(&file).await.unwrap();
    assert!(client.marks(&root.join("b.md")).await.is_none());
    tokio::time::sleep(Duration::from_millis(20)).await;
    let asked = [
        "textDocument/didOpen",
        "textDocument/documentSymbol",
        "textDocument/didClose",
    ];
    let greets = [
        "initialize",
        "initialized",
        "workspace/didChangeConfiguration",
    ];
    let whole = [&greets[..], &asked, &asked].concat();
    assert_eq!(all(&mut methods), whole);
}

#[tokio::test]
async fn an_edit_hears_of_the_errors_that_it_made_and_of_no_older_one() {
    for says in [Says::WhenAsked, Says::ByItself] {
        let (_dir, root) = project();
        let (client, mut methods) = play(says, &root).await;
        let client = client.unwrap();
        let file = root.join("a.go");
        std::fs::write(&file, "new\nbad old\nbad new\n").unwrap();
        std::fs::write(root.join("b.go"), "package a\n").unwrap();
        let new = client.new_faults(&file, "bad old\n").await.unwrap();
        let new: Vec<(u64, &str)> = new.iter().map(|f| (f.line, f.text.as_str())).collect();
        assert_eq!(new, [(3, "bad new")]);
        assert_eq!(
            client.new_faults(&file, "bad old\nbad new").await,
            Some(vec![])
        );
        // What a command made meanwhile is told first, and once.
        let told = all(&mut methods);
        let changed = |m: &&String| *m == "workspace/didChangeWatchedFiles";
        assert_eq!(told.iter().filter(changed).count(), 1, "{told:?}");
    }
}

#[tokio::test]
async fn a_project_that_nobody_trusts_or_that_has_no_plugin_has_no_server() {
    let (_dir, root) = project();
    let home = Home::at(root.join("cdeck"));
    let code = Code::new(home, Env::from_pairs([("HOME", &*root.to_string_lossy())]));
    let files = vec![Was {
        path: root.join("a.go"),
        text: String::new(),
    }];
    assert_eq!(
        code.answer(&root, Question::Errors { files }).await,
        json!([])
    );
}
