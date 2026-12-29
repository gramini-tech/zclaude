//! An editor's exchange with `cdeck acp`, line by line, against a daemon and its workers.

#![cfg(unix)]

use std::io::{BufRead as _, BufReader, PipeWriter, Write as _};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::deck_contract::{Machine, TOKEN, is, reply};
use crate::harness::testkit;
use crate::model::api::Client;
use crate::model::testkit::{Answer, http_server};

/// The editor's end of the line.
struct Editor {
    to: PipeWriter,
    from: Receiver<Value>,
    /// Everything that was heard.
    heard: Vec<Value>,
    asked: u64,
}

fn update(kind: &str) -> impl Fn(&Value) -> bool {
    move |m| m["params"]["update"]["sessionUpdate"] == kind
}

fn method(name: &str) -> impl Fn(&Value) -> bool {
    move |m| m["method"] == name
}

impl Editor {
    fn start(machine: &Machine, forms: bool) -> Self {
        let address = machine.url.trim_start_matches("http://").parse().unwrap();
        let (input, to) = std::io::pipe().unwrap();
        let (out, ours) = std::io::pipe().unwrap();
        let dial: crate::acp::Dial = Arc::new(move || Ok(Client::at(address, TOKEN)));
        std::thread::spawn(move || {
            let start = json!({ "harness": "native" });
            crate::acp::serve(dial, start, BufReader::new(input), Box::new(ours));
        });
        let (says, from) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let _ = says.send(serde_json::from_str(&line.unwrap()).unwrap());
            }
        });
        let mut editor = Self {
            to,
            from,
            heard: vec![],
            asked: 0,
        };
        let can = if forms {
            json!({ "elicitation": { "form": {} } })
        } else {
            json!({})
        };
        let hello = json!({ "protocolVersion": 1, "clientCapabilities": can });
        let said = editor.call("initialize", &hello);
        assert_eq!(said["protocolVersion"], 1);
        editor
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.to, "{message}").unwrap();
    }

    /// Ask without waiting; the number the answer will have.
    fn ask(&mut self, method: &str, params: &Value) -> u64 {
        self.asked += 1;
        let id = self.asked;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    fn until(&mut self, what: impl Fn(&Value) -> bool) -> Value {
        loop {
            let next = self.from.recv_timeout(Duration::from_secs(20));
            let next = next.unwrap_or_else(|_| panic!("it never came: {}", json!(self.heard)));
            self.heard.push(next.clone());
            if what(&next) {
                return next;
            }
        }
    }

    fn answer_to(&mut self, id: u64) -> Value {
        self.until(|m| m["id"] == id && m.get("method").is_none())
    }

    fn call(&mut self, method: &str, params: &Value) -> Value {
        let id = self.ask(method, params);
        let said = self.answer_to(id);
        assert!(said.get("error").is_none(), "{method}: {said}");
        said["result"].clone()
    }

    /// Open a session of its own in the machine's folder.
    fn new_session(&mut self, machine: &Machine) -> String {
        let new = self.call("session/new", &json!({ "cwd": machine.work() }));
        new["sessionId"].as_str().unwrap().to_owned()
    }

    fn prompt(&mut self, session: &str, words: &str) -> u64 {
        let said = json!([{ "type": "text", "text": words }]);
        self.ask(
            "session/prompt",
            &json!({ "sessionId": session, "prompt": said }),
        )
    }

    fn ends(&mut self, id: u64, reason: &str) {
        assert_eq!(self.answer_to(id)["result"]["stopReason"], reason);
    }

    /// The updates of `kind` in what was heard.
    fn updates(&self, kind: &str) -> Vec<Value> {
        let all = self.heard.iter().filter(|m| update(kind)(m));
        all.map(|m| m["params"]["update"].clone()).collect()
    }

    /// What the agent said since the last call of this.
    fn words(&mut self) -> String {
        let said = self.updates("agent_message_chunk");
        self.heard.clear();
        let texts = said.iter().map(|u| u["content"]["text"].as_str().unwrap());
        texts.collect()
    }
}

/// `what` with an editor at work, off the threads that serve the machine.
async fn with_editor(
    machine: Machine,
    forms: bool,
    what: impl FnOnce(&Machine, &mut Editor) + Send + 'static,
) {
    let done = crate::model::pool::begin(move || {
        let mut editor = Editor::start(&machine, forms);
        what(&machine, &mut editor);
    });
    done.await.unwrap();
}

/// How the option `id` is set.
fn set_to<'a>(all: &'a Value, id: &str) -> &'a Value {
    let mut all = all["configOptions"].as_array().unwrap().iter();
    &all.find(|o| o["id"] == id).unwrap()["currentValue"]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_works_in_a_session_and_opens_it_again_with_all_that_was_said() {
    let machine = Machine::new().await;
    with_editor(machine, false, |machine, editor| {
        let cwd = machine.work();
        let id = editor.new_session(machine);
        let commands = editor.until(update("available_commands_update"));
        assert!(commands.to_string().contains("\"compact\""), "{commands}");

        let prompt = editor.prompt(&id, "What is here?");
        editor.ends(prompt, "end_turn");
        let echoed = editor.updates("user_message_chunk");
        assert_eq!(echoed.len(), 0, "it said that itself: {echoed:?}");
        let calls = editor.updates("tool_call");
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0]["kind"], "read");
        assert_eq!(editor.words(), "It holds a file.");

        let mode = json!({ "sessionId": id, "configId": "mode", "value": "plan" });
        let set = editor.call("session/set_config_option", &mode);
        assert_eq!(set_to(&set, "mode"), "plan");
        let listed = editor.call("session/list", &json!({ "cwd": cwd }));
        assert_eq!(listed["sessions"][0]["title"], "What is here?");
        let elsewhere = editor.call("session/list", &json!({ "cwd": "/elsewhere" }));
        assert_eq!(elsewhere["sessions"], json!([]));

        // The setting is an event too, which comes before the answer or after it.
        if editor.updates("config_option_update").is_empty() {
            editor.until(update("config_option_update"));
        }
        editor.heard.clear();
        let load = json!({ "sessionId": id, "cwd": cwd });
        let loaded = editor.call("session/load", &load);
        assert_eq!(set_to(&loaded, "mode"), "plan");
        let kinds: Vec<&str> = editor
            .heard
            .iter()
            .filter_map(|m| m["params"]["update"]["sessionUpdate"].as_str())
            .filter(|kind| *kind != "session_info_update")
            .collect();
        let whole = [
            "user_message_chunk",
            "tool_call",
            "tool_call_update",
            "agent_message_chunk",
        ];
        assert_eq!(kinds, whole, "all of it, before the answer");
        editor.heard.clear();
        let resumed = editor.call("session/resume", &load);
        assert_eq!(set_to(&resumed, "mode"), "plan");
        assert_eq!(editor.updates("user_message_chunk").len(), 0);

        editor.call("session/delete", &json!({ "sessionId": id }));
        editor.call("session/delete", &json!({ "sessionId": id }));
        let listed = editor.call("session/list", &json!({}));
        assert_eq!(listed["sessions"], json!([]));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_editor_asks_for_wrongly_is_refused_and_the_line_goes_on() {
    let machine = Machine::new().await;
    with_editor(machine, false, |machine, editor| {
        editor.to.write_all(b"{ not json\n\n").unwrap();
        let garbled = editor.until(|m| m["id"].is_null() && m.get("error").is_some());
        assert_eq!(garbled["error"]["code"], -32700);
        let gone = json!({ "sessionId": "gone", "cwd": machine.work() });
        for (method, params, code) in [
            ("session/fork", json!({}), -32601),
            ("session/load", gone.clone(), -32002),
            ("session/prompt", gone, -32602),
            ("session/new", json!({ "cwd": "/not/there" }), -32602),
        ] {
            let id = editor.ask(method, &params);
            let said = editor.answer_to(id);
            assert_eq!(said["error"]["code"], code, "{said}");
        }
        let session = editor.new_session(machine);
        for prompt in [json!([]), json!([{ "type": "audio", "data": "" }])] {
            let params = json!({ "sessionId": session, "prompt": prompt });
            let id = editor.ask("session/prompt", &params);
            assert_eq!(editor.answer_to(id)["error"]["code"], -32602);
        }
    })
    .await;
}

fn chose(request: &Value, outcome: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "outcome": outcome } })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_is_given_in_the_editor_in_words_or_elsewhere() {
    let machine = Machine::new().await;
    testkit::program(machine.dir.path(), &machine.work(), "t2");
    machine.open("t2", "claude-code").await;
    let runtime = tokio::runtime::Handle::current();
    with_editor(machine, false, move |machine, editor| {
        editor.call(
            "session/load",
            &json!({ "sessionId": "t2", "cwd": machine.work() }),
        );
        let prompt = editor.prompt("t2", "list");
        let asks = editor.until(method("session/request_permission"));
        let options = asks["params"]["options"].as_array().unwrap();
        assert_eq!(options[0]["kind"], "allow_once");
        assert_eq!(options.last().unwrap()["kind"], "reject_once");
        let allow = json!({ "outcome": "selected", "optionId": options[0]["optionId"] });
        editor.send(&chose(&asks, &allow));
        editor.ends(prompt, "end_turn");

        // Put away: it is asked in words, and the next prompt is the answer.
        let prompt = editor.prompt("t2", "list");
        let asks = editor.until(method("session/request_permission"));
        editor.heard.clear();
        editor.send(&chose(&asks, &json!({ "outcome": "cancelled" })));
        editor.ends(prompt, "end_turn");
        let said = editor.words();
        assert!(
            said.contains("\n1. ") && said.contains("a number"),
            "{said}"
        );
        let prompt = editor.prompt("t2", "1");
        editor.ends(prompt, "end_turn");

        // Answered at the deck: the editor's question goes away.
        let prompt = editor.prompt("t2", "list");
        let asks = editor.until(method("session/request_permission"));
        let call = asks["params"]["toolCall"]["toolCallId"].as_str().unwrap();
        let ask = call.strip_prefix("ask-").unwrap();
        let given = json!({ "do": "answer", "ask": ask, "value": { "allow": 0 } });
        let answered = runtime.block_on(machine.order("t2", "elsewhere", given));
        assert_eq!(answered.0, 200);
        let gone = editor.until(method("$/cancel_request"));
        assert_eq!(gone["params"]["requestId"], asks["id"]);
        editor.ends(prompt, "end_turn");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_is_called_off_by_its_session_or_by_its_prompt() {
    let machine = Machine::new().await;
    testkit::program(machine.dir.path(), &machine.work(), "t2");
    machine.open("t2", "claude-code").await;
    with_editor(machine, false, |machine, editor| {
        editor.call(
            "session/load",
            &json!({ "sessionId": "t2", "cwd": machine.work() }),
        );
        for by_prompt in [false, true] {
            let prompt = editor.prompt("t2", "hang");
            editor.until(update("tool_call"));
            let (method, params) = if by_prompt {
                ("$/cancel_request", json!({ "requestId": prompt }))
            } else {
                ("session/cancel", json!({ "sessionId": "t2" }))
            };
            editor.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
            editor.ends(prompt, "cancelled");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folding_up_is_answered_when_it_is_over() {
    let machine = Machine::new().await;
    with_editor(machine, false, |machine, editor| {
        let id = editor.new_session(machine);
        let prompt = editor.prompt(&id, "/compact");
        editor.ends(prompt, "end_turn");
        assert_eq!(editor.words(), "Nothing was folded up.");
    })
    .await;
}

/// Asks which table goes, and then says what it was told.
fn asking() -> String {
    let (url, _) = http_server(|request| {
        let body = &request.body;
        let text = if body.contains("tool_result") {
            let is_new = body.matches("The new one").count() > 1;
            let said = if is_new { "New it is." } else { "Old it is." };
            reply(
                &json!({"type":"text","text":""}),
                &json!({"type":"text_delta","text":said}),
                "end_turn",
            )
        } else {
            let input = json!({
                "question": "Which table goes?",
                "options": [{ "label": "The old one" }, { "label": "The new one" }],
                "recommended": "The old one", "undoable": false,
            });
            reply(
                &json!({"type":"tool_use","id":"c1","name":"ask","input":{}}),
                &json!({"type":"input_json_delta","partial_json":input.to_string()}),
                "tool_use",
            )
        };
        Answer::status(200, &text).with_header("content-type", "text/event-stream")
    });
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_a_form_where_the_editor_has_them() {
    let machine = Machine::with(asking()).await;
    with_editor(machine, true, |machine, editor| {
        let id = editor.new_session(machine);
        let prompt = editor.prompt(&id, "Tidy up");
        let asks = editor.until(method("elicitation/create"));
        let message = asks["params"]["message"].as_str().unwrap();
        assert!(message.starts_with("Which table goes?"), "{message}");
        let schema = &asks["params"]["requestedSchema"]["properties"]["answer"];
        let second = &schema["oneOf"][1]["const"];
        let filled = json!({ "action": "accept", "content": { "answer": second } });
        editor.heard.clear();
        editor.send(&json!({ "jsonrpc": "2.0", "id": asks["id"], "result": filled }));
        editor.ends(prompt, "end_turn");
        assert_eq!(editor.words(), "New it is.");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_in_words_is_answered_by_the_next_prompt() {
    let machine = Machine::with(asking()).await;
    with_editor(machine, false, |machine, editor| {
        let id = editor.new_session(machine);
        let prompt = editor.prompt(&id, "Tidy up");
        // The editor lets nobody write until the prompt is over.
        editor.ends(prompt, "end_turn");
        let said = editor.words();
        assert!(said.contains("Which table goes?"), "{said}");
        assert!(said.contains("\n2. The new one"), "{said}");
        let prompt = editor.prompt(&id, "2");
        editor.ends(prompt, "end_turn");
        assert_eq!(editor.words(), "New it is.");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_takes_images_and_says_what_can_be_called_up() {
    let machine = Machine::new().await;
    let skill = machine.work().join(".claude/skills/tidy");
    std::fs::create_dir_all(&skill).unwrap();
    let text = "---\nname: tidy\ndescription: Tidies up. At length.\n---\nDo it.\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    machine.open("t1", "native").await;
    let (status, said) = machine
        .call("GET", "sessions/t1/commands", TOKEN, &Value::Null)
        .await;
    assert_eq!(status, 200, "{said}");
    let commands = said["commands"].as_array().unwrap();
    let tidy = commands.iter().find(|c| c["name"] == "tidy").unwrap();
    assert_eq!(tidy["about"], "Tidies up.");

    let give = async |bytes: Vec<u8>| {
        let request = machine.request("POST", "sessions/t1/piles", TOKEN);
        let said = request.body(bytes).send().await.unwrap();
        (said.status().as_u16(), said.json::<Value>().await.unwrap())
    };
    let png = b"\x89PNG\r\n\x1a\n and the rest".to_vec();
    let (status, kept) = give(png.clone()).await;
    assert_eq!(status, 200, "{kept}");
    let path = format!("sessions/t1/piles/{}", kept["pile"].as_str().unwrap());
    let back = machine.request("GET", &path, TOKEN).send().await.unwrap();
    assert_eq!(back.bytes().await.unwrap(), png);
    assert_eq!(give(b"plain words".to_vec()).await.0, 400);
    assert_eq!(give(b"%PDF-1.7 and the rest".to_vec()).await.0, 200);
    let mut large = png;
    large.resize(3_800_000, 0);
    let (status, said) = give(large).await;
    assert_eq!(status, 400);
    assert!(said.to_string().contains("larger"), "{said}");
    machine.say("t1", "p1", "look").await;
    machine.read("t1", 0, is("ended")).await;
}
