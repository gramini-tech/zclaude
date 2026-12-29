use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use serde_json::json;

use super::*;
use crate::model::testkit::{Answer, Seen, http_server};
use crate::native::cancel::Cancel;

/// A server in shell: modern when it knows `server/discover`, else of the kind before.
pub fn fake(modern: bool) -> Server {
    let script = r#"
id() { local r=${1#*'"id":'}; echo "${r%%,*}"; }
while IFS= read -r l; do case $l in
*server/discover*) if [ MODERN = true ]; then echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"supportedVersions\":[\"2026-07-28\"],\"instructions\":\"be kind\"}}"; else echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"error\":{\"code\":-32601,\"message\":\"what?\"}}"; fi;;
*'"initialize"'*) echo '{"jsonrpc":"2.0","id":"s1","method":"roots/list"}'; echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"protocolVersion\":\"2025-06-18\",\"instructions\":\"be kind\"}}";;
*tools/list*cursor*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"tools\":[{\"name\":\"hang\"}]}}";;
*tools/list*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"tools\":[{\"name\":\"echo\",\"description\":\"Says it back\",\"inputSchema\":{\"type\":\"object\"}}],\"nextCursor\":\"2\"}}";;
*tools/call*'"echo"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$(id "$l"),\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"$WHO said it\"}]}}";;
*tools/call*'"die"'*) echo "no more" >&2; exit 1;;
esac; done"#;
    Server {
        name: "fake".into(),
        how: How::Program {
            command: "bash".into(),
            args: vec!["-c".into(), script.replace("MODERN", &modern.to_string())],
            env: [("WHO".to_owned(), format!("it, in {SESSION},"))].into(),
        },
        limit: None,
    }
}

/// Whoever starts a server in these tests: its login is the number of times that one was refused.
#[derive(Default)]
struct Here(AtomicUsize);

pub fn here() -> Arc<dyn Host> {
    Arc::new(Here::default())
}

impl Host for Here {
    fn session(&self) -> &'static str {
        "s1"
    }

    fn folder(&self) -> &Path {
        Path::new("/work/shop")
    }

    fn command<'a>(&'a self, program: &'a str, args: &'a [String]) -> BoxFuture<'a, Command> {
        let mut command = Command::new(program);
        command.args(args);
        Box::pin(async { command })
    }

    fn token(&self, need: Need) -> BoxFuture<'_, Result<Option<String>, String>> {
        let is_refused = usize::from(need.refused.is_some());
        let times = is_refused + self.0.fetch_add(is_refused, Ordering::SeqCst);
        Box::pin(async move { Ok(Some(format!("t{times}"))) })
    }

    fn headers<'a>(
        &'a self,
        name: &'a str,
        _: &'a str,
        helper: &'a str,
    ) -> BoxFuture<'a, Result<BTreeMap<String, String>, String>> {
        let said = [("X-Helped".to_owned(), format!("{name} {helper}"))];
        Box::pin(async { Ok(said.into()) })
    }
}

/// Somebody who says the same to every question.
pub struct Says(pub Value);

impl Person for Says {
    fn answer<'a>(&'a self, _: &'a Value) -> BoxFuture<'a, Value> {
        Box::pin(async { self.0.clone() })
    }
}

fn yes() -> Says {
    Says(json!({ "action": "accept", "content": { "size": "s" } }))
}

pub fn at(url: &str, more: &Value) -> Server {
    let mut entry = json!({ "url": url });
    entry
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    Server::of("shop", &entry, &|_| None).unwrap()
}

fn id_of(body: &Value) -> Value {
    body.get("id").cloned().unwrap_or_default()
}

pub fn result(body: &Value, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id_of(body), "result": result })
}

#[tokio::test]
async fn a_server_of_either_kind_says_what_it_offers_and_is_called() {
    for modern in [true, false] {
        let client = Client::start(&fake(modern), Arc::new(Here::default()))
            .await
            .unwrap();
        let card = client.card();
        assert_eq!(card.instructions, "be kind");
        let names: Vec<&str> = card.tools.iter().map(|t| &*t.name).collect();
        assert_eq!(names, ["echo", "hang"]);
        let (no, stop, person) = (Cancel::default(), Cancel::default(), yes());
        let said = client.call("echo", &json!({}), &no, &person).await.unwrap();
        assert_eq!(said["content"][0]["text"], "it, in s1, said it");
        stop.cancel();
        let stopped = client.call("hang", &json!({}), &stop, &person).await;
        assert_eq!(stopped, Err(McpError::Stopped));
        let gone = client
            .call("die", &json!({}), &no, &person)
            .await
            .unwrap_err();
        assert!(matches!(gone, McpError::Gone(_)), "{gone}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(client.is_gone());
    }
}

/// A modern server behind a sign-in, whose tool has a question.
fn modern(seen: &Seen) -> Answer {
    if seen.header("authorization") != Some("Bearer t1") {
        return Answer::status(401, "").with_header("www-authenticate", "Bearer");
    }
    let body: Value = serde_json::from_str(&seen.body).unwrap();
    assert_eq!(seen.header("mcp-method"), body["method"].as_str());
    let params = &body["params"];
    let answer = match body["method"].as_str().unwrap() {
        "server/discover" => {
            json!({ "capabilities": { "tools": {}, "resources": {}, "prompts": {} } })
        }
        "tools/list" => json!({ "tools": [{ "name": "buy", "inputSchema": { "properties": {
            "city": { "type": "string", "x-mcp-header": "City" } } } }] }),
        "prompts/list" => {
            json!({ "prompts": [{ "name": "greet", "arguments": [{ "name": "who" }] }] })
        }
        "prompts/get" => {
            json!({ "messages": [{ "role": "user", "content": params["arguments"]["who"] }] })
        }
        "resources/list" => json!({ "resources": [{ "uri": "a://1" }] }),
        "resources/read" => json!({ "contents": [{ "uri": params["uri"], "text": "one" }] }),
        "tools/call" if params["inputResponses"].is_null() => {
            assert_eq!(seen.header("mcp-param-city"), Some("Pune"));
            json!({ "resultType": "input_required", "requestState": "s-1", "inputRequests": {
                "q": { "method": "elicitation/create", "params": { "message": "Which size?" } },
                "r": { "method": "roots/list" },
            } })
        }
        "tools/call" => {
            assert_eq!(params["requestState"], "s-1");
            let answers = &params["inputResponses"];
            json!({ "content": [answers["q"]["content"]["size"], answers["r"]["roots"][0]["name"]] })
        }
        _ => return Answer::status(404, "?"),
    };
    let text = result(&body, &answer).to_string();
    Answer::status(200, &format!("event: message\ndata: {text}\n\n"))
        .with_header("content-type", "text/event-stream")
}

#[tokio::test]
async fn a_login_is_renewed_once_and_a_question_is_answered_with_the_call_sent_again() {
    let (base, seen) = http_server(modern);
    let (host, person, no) = (Arc::new(Here::default()), yes(), Cancel::default());
    let server = at(&base, &json!({ "headersHelper": "say" }));
    let client = Client::start(&server, host).await.unwrap();
    let card = client.card();
    let names: Vec<&str> = card.tools.iter().map(|t| &*t.name).collect();
    assert_eq!(names, ["buy", "list_resources", "read_resource"]);
    assert_eq!(card.prompts[0].takes, ["who"]);
    let bought = client
        .call("buy", &json!({ "city": "Pune" }), &no, &person)
        .await
        .unwrap();
    assert_eq!(bought["content"], json!(["s", "shop"]));
    let list = client
        .call("list_resources", &json!({}), &no, &person)
        .await
        .unwrap();
    assert_eq!(list["resources"][0]["uri"], "a://1");
    let read = client
        .call("read_resource", &json!({ "uri": "a://1" }), &no, &person)
        .await;
    assert_eq!(read.unwrap()["contents"][0]["text"], "one");
    let given = [("who".to_owned(), json!("you"))].into_iter().collect();
    let greeted = client.prompt("greet", &given, &no, &person).await.unwrap();
    assert_eq!(greeted["messages"][0]["content"], "you");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].header("x-helped"), Some("shop say"));
    let refused = seen
        .iter()
        .filter(|s| s.header("authorization") == Some("Bearer t0"));
    assert_eq!(refused.count(), 1, "the newer login is kept");
}

#[tokio::test]
async fn a_key_of_the_file_that_is_refused_is_not_replaced_by_a_login() {
    let (base, _) = http_server(|_| Answer::status(401, ""));
    let server = at(
        &base,
        &json!({ "headers": { "Authorization": "Bearer mine" } }),
    );
    let refused = Client::start(&server, Arc::new(Here::default()))
        .await
        .err();
    assert_eq!(refused, Some(McpError::SignIn));
}

#[tokio::test]
async fn a_session_that_the_server_has_forgotten_is_over() {
    let forgotten = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&forgotten);
    let (base, _) = http_server(move |seen| {
        let Ok(body) = serde_json::from_str::<Value>(&seen.body) else {
            return Answer::status(405, "");
        };
        match body["method"].as_str().unwrap() {
            "server/discover" => Answer::status(400, "no"),
            "initialize" => Answer::ok(&result(
                &body,
                &json!({ "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} } }),
            ))
            .with_header("mcp-session-id", "one"),
            method => {
                assert_eq!(seen.header("mcp-session-id"), Some("one"));
                assert_eq!(seen.header("mcp-protocol-version"), Some("2025-06-18"));
                match method {
                    "tools/list" => {
                        Answer::ok(&result(&body, &json!({ "tools": [{ "name": "a" }] })))
                    }
                    "tools/call" => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Answer::status(404, "")
                    }
                    _ => Answer::status(202, ""),
                }
            }
        }
    });
    let client = Client::start(&at(&base, &json!({})), Arc::new(Here::default()))
        .await
        .unwrap();
    let said = client
        .call("a", &json!({}), &Cancel::default(), &yes())
        .await;
    assert!(matches!(said, Err(McpError::Gone(_))), "{said:?}");
    assert!(client.is_gone(), "the next call begins a new one");
    assert_eq!(forgotten.load(Ordering::SeqCst), 1);
}

/// One request of a connection: its first line and its body.
fn asked(stream: &TcpStream) -> (String, String) {
    let mut reader = BufReader::new(stream);
    let (mut first, mut length) = (String::new(), 0);
    reader.read_line(&mut first).unwrap();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(text) = line.to_lowercase().strip_prefix("content-length:") {
            length = text.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (first, String::from_utf8(body).unwrap())
}

/// Send `events` over a stream until they end.
fn passed_on(stream: &mut TcpStream, events: mpsc::Receiver<String>) {
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
    stream.write_all(head.as_bytes()).unwrap();
    for event in events {
        if stream.write_all(event.as_bytes()).is_err() {
            return;
        }
    }
}

/// A server of 2024: it answers over one stream, and its tool asks before it ends.
fn oldest() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/sse", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (say, events) = mpsc::channel::<String>();
        let mut events = Some(events);
        let mut called = Value::Null;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (first, body) = asked(&stream);
            if first.starts_with("GET /sse") {
                let events = events.take().unwrap();
                say.send("event: endpoint\ndata: /say?s=1\n\n".to_owned())
                    .unwrap();
                std::thread::spawn(move || passed_on(&mut stream, events));
                continue;
            }
            let is_door = first.starts_with("POST /say?s=1");
            let status = if is_door { "202 Accepted" } else { "405 No" };
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            )
            .unwrap();
            if !is_door {
                continue;
            }
            let body: Value = serde_json::from_str(&body).unwrap();
            let answer = match body["method"].as_str() {
                Some("initialize") => result(
                    &body,
                    &json!({ "protocolVersion": "2024-11-05", "capabilities": { "tools": {} } }),
                ),
                Some("tools/list") => result(&body, &json!({ "tools": [{ "name": "buy" }] })),
                Some("tools/call") => {
                    called = body;
                    json!({ "id": "q", "method": "elicitation/create", "params": { "message": "Which?" } })
                }
                // The answer to its question.
                None => result(
                    &called,
                    &json!({ "content": [body["result"]["content"]["size"]] }),
                ),
                Some(_) => continue,
            };
            say.send(format!("data: {answer}\n\n")).unwrap();
        }
    });
    base
}

#[tokio::test]
async fn a_server_of_the_oldest_kind_is_spoken_to_and_asks_while_it_works() {
    for entry in [json!({ "type": "sse" }), json!({})] {
        let server = at(&oldest(), &entry);
        let client = Client::start(&server, Arc::new(Here::default()))
            .await
            .unwrap();
        let said = client
            .call("buy", &json!({}), &Cancel::default(), &yes())
            .await;
        assert_eq!(said.unwrap()["content"], json!(["s"]));
    }
}
