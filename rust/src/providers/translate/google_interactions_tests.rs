//! The translator against what Google sent and was sent: three recorded exchanges
//! (`fixtures/README.md` says whose), and the shapes that those do not have.

use bytes::Bytes;
use serde_json::{Value, json};

use super::super::testkit;
use super::*;

const CALL: &str = include_str!("fixtures/interactions_call.sse");
const ANSWER: &str = include_str!("fixtures/interactions_answer.sse");
const THOUGHT: &str = include_str!("fixtures/interactions_thought.sse");

fn recorded() -> Value {
    testkit::parse(include_str!("fixtures/interactions_requests.json"))
}

/// The request whose translation is the first one recorded.
fn weather() -> Value {
    json!({
        "model": "claude-x", "max_tokens": 2048, "stream": true,
        "system": "Use get_weather for weather questions. Answer concisely after receiving the result.",
        "thinking": {"type": "adaptive"}, "output_config": {"effort": "low"},
        "tools": [{"name": "get_weather", "description": "Get current weather for a city.", "input_schema": {
            "type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"], "additionalProperties": false}}],
        "tool_choice": {"type": "tool", "name": "get_weather"},
        "messages": [{"role": "user", "content": "What is the weather in Paris?"}],
    })
}

/// A request with these messages and nothing else.
fn with(messages: &Value) -> Value {
    json!({"max_tokens": 9, "messages": messages})
}

fn steps_of(messages: &Value) -> Vec<Value> {
    let sent = request(&with(messages), "m").unwrap();
    sent["input"].as_array().unwrap().clone()
}

/// A stream's frames, its bytes cut in two at `cut`, and how it ended.
fn streamed(wire: &str, cut: usize) -> (Vec<Bytes>, Option<Unsupported>) {
    let mut stream = Interactions.stream("s");
    let mut frames = stream.feed(&wire.as_bytes()[..cut]);
    frames.extend(stream.feed(&wire.as_bytes()[cut..]));
    match stream.finish() {
        Ok(more) => {
            frames.extend(more);
            (frames, None)
        }
        Err(why) => (frames, Some(why)),
    }
}

fn whole_of(wire: &str) -> Value {
    whole(wire.as_bytes()).unwrap()
}

/// A stream of these events, whose interaction ends with `end`.
fn wire(events: &[Value], end: &Value) -> String {
    let created =
        json!({"event_type": "interaction.created", "interaction": {"model": "gemini-x"}});
    let done = json!({"event_type": "interaction.completed", "interaction": end});
    std::iter::once(&created)
        .chain(events)
        .chain([&done])
        .map(|event| format!("event: x\ndata: {event}\n\n"))
        .chain(["event: done\ndata: [DONE]\n\n".to_owned()])
        .collect()
}

fn start(index: u64, step: &Value) -> Value {
    json!({"event_type": "step.start", "index": index, "step": step})
}

fn delta(index: u64, delta: &Value) -> Value {
    json!({"event_type": "step.delta", "index": index, "delta": delta})
}

fn stop(index: u64) -> Value {
    json!({"event_type": "step.stop", "index": index})
}

#[test]
fn a_question_is_sent_as_google_was_sent_it() {
    assert_eq!(
        request(&weather(), "gemini-3.8-flash").unwrap(),
        recorded()["first"]
    );
}

#[test]
fn what_google_answered_goes_back_to_it_with_every_signature() {
    let reply = whole_of(CALL);
    let mut next = weather();
    next["tool_choice"] = json!({"type": "none"});
    let messages = next["messages"].as_array_mut().unwrap();
    messages.push(json!({"role": "assistant", "content": reply["content"]}));
    messages.push(json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "call_1850980", "content": "R"}]}));
    let mut wanted = recorded()["second"].clone();
    wanted["input"][3]["result"] = json!("R");
    assert_eq!(request(&next, "gemini-3.8-flash").unwrap(), wanted);
}

#[test]
fn a_stream_is_the_same_message_wherever_its_bytes_are_cut() {
    for recording in [CALL, ANSWER, THOUGHT] {
        let whole = whole_of(recording);
        for cut in 0..=recording.len() {
            let (frames, failed) = streamed(recording, cut);
            assert!(failed.is_none(), "cut at {cut}: {failed:?}");
            let (content, end) = testkit::assembled(&frames);
            assert_eq!(json!(content), whole["content"], "cut at {cut}");
            assert_eq!(end["delta"]["stop_reason"], whole["stop_reason"]);
            assert_eq!(end["usage"], whole["usage"]);
        }
    }
}

#[test]
fn an_answer_has_its_text_its_reason_and_its_counts() {
    let reply = whole_of(ANSWER);
    assert_eq!(
        reply["content"][1]["text"],
        "The weather in Paris is sunny with a temperature of 22°C."
    );
    assert_eq!(reply["stop_reason"], "end_turn");
    let call = whole_of(CALL);
    assert_eq!(call["stop_reason"], "tool_use");
    assert_eq!(call["content"][2]["input"], json!({"city": "Paris"}));
    assert_ne!(reply["id"], call["id"], "clients tell messages apart by it");
    let thought = whole_of(THOUGHT);
    assert_eq!(thought["usage"]["output_tokens"], 399 + 1276);
    let shown = thought["content"][0]["thinking"].as_str().unwrap();
    assert!(shown.starts_with("**Analyzing Congruences**") && shown.contains("**Combining"));
    let cached = json!({"status": "completed", "usage":
        {"total_input_tokens": 100, "total_cached_tokens": 60, "total_output_tokens": 5}});
    assert_eq!(
        whole_of(&wire(&[], &cached))["usage"],
        json!({"input_tokens": 40, "cache_read_input_tokens": 60,
               "cache_creation_input_tokens": 0, "output_tokens": 5})
    );
}

#[test]
fn a_stream_that_breaks_off_is_no_answer() {
    for recording in [CALL, ANSWER] {
        let cut = recording.find("event: interaction.completed").unwrap();
        assert!(whole(&recording.as_bytes()[..cut]).is_err());
        let (_, failed) = streamed(&recording[..cut], 9);
        assert!(failed.unwrap().0.contains("ended before"));
    }
}

#[test]
fn every_other_end_is_a_failure_in_google_s_words_or_a_refusal() {
    let text = [
        start(0, &json!({"type": "model_output"})),
        delta(0, &json!({"type": "text", "text": "Hal"})),
    ];
    let ends = |status: &str, errors: Value| {
        whole(wire(&text, &json!({"status": status, "errors": errors})).as_bytes())
    };
    let cut = ends("incomplete", json!([])).unwrap();
    assert_eq!(cut["stop_reason"], "max_tokens");
    assert_eq!(cut["content"], json!([{"type": "text", "text": "Hal"}]));
    for code in ["CONTENT_BLOCKED", "content-blocked", "SAFETY"] {
        let held = ends("failed", json!([{"code": code, "message": "no"}])).unwrap();
        assert_eq!(held["stop_reason"], "refusal", "{code}");
    }
    let failed = ends(
        "failed",
        json!([{"code": "MALFORMED_TOOL_CALL", "message": "bad call"}]),
    );
    assert_eq!(
        failed.unwrap_err().0,
        "google [MALFORMED_TOOL_CALL]: bad call"
    );
    assert!(ends("cancelled", json!([])).is_err());
    assert!(ends("requires_continuation", json!([])).is_err());
    let long = json!({"event_type": "error", "error": {"code": "invalid_argument",
        "message": "The input token count (9) exceeds the maximum number of tokens allowed (8)."}});
    let long = whole(wire(&[long], &Value::Null).as_bytes()).unwrap_err();
    assert!(long.0.starts_with("prompt is too long: "), "{}", long.0);
}

#[test]
fn a_call_is_reported_only_when_it_is_whole() {
    let call = json!({"type": "function_call", "id": "c1", "name": "look", "arguments": {"a": 1}});
    let done = json!({"status": "completed"});
    let given = whole_of(&wire(&[start(0, &call), stop(0)], &done));
    assert_eq!(given["content"][0]["input"], json!({"a": 1}));
    assert_eq!(
        whole_of(&wire(&[start(0, &call)], &done))["stop_reason"],
        "tool_use",
        "its stop left out"
    );
    let half = [
        start(0, &call),
        delta(
            0,
            &json!({"type": "arguments_delta", "arguments": "{\"a\":"}),
        ),
    ];
    let cut = whole_of(&wire(&half, &json!({"status": "incomplete"})));
    assert_eq!(cut["content"], json!([]));
    assert!(whole(wire(&half, &done).as_bytes()).is_err());
    for odd in [
        start(0, &json!({"type": "video"})),
        delta(4, &json!({"type": "text", "text": "x"})),
    ] {
        assert!(whole(wire(&[odd], &done).as_bytes()).is_err());
    }
    let note = json!({"event_type": "step.sparkle", "index": 0});
    assert!(
        whole(wire(&[note], &done).as_bytes()).is_ok(),
        "a new event"
    );
}

#[test]
fn a_call_that_nobody_signed_gets_the_stand_in_once() {
    let call = |id: &str| json!({"type": "tool_use", "id": id, "name": "look", "input": {}});
    let result = |id: &str| json!({"type": "tool_result", "tool_use_id": id, "content": "ok"});
    let steps = steps_of(&json!([
        {"role": "user", "content": "go"},
        {"role": "assistant", "content": [
            {"type": "thinking", "thinking": "hm", "signature": "another provider's"},
            {"type": "redacted_thinking", "data": "x"},
            {"type": "text", "text": "I look."}, call("a"), call("b")]},
        {"role": "user", "content": [result("a"), result("b"), {"type": "text", "text": "and?"}]},
    ]));
    let kinds: Vec<_> = steps.iter().map(|step| s(step, "type").unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "user_input",
            "model_output",
            "function_call",
            "function_call",
            "function_result",
            "function_result",
            "user_input"
        ]
    );
    assert_eq!(steps[2]["signature"], DUMMY_SIGNATURE);
    assert_eq!(steps[3].get("signature"), None);
    let thought = packed(&json!({"type": "thought", "signature": "s"}));
    let signed = steps_of(&json!([{"role": "assistant", "content": [
        {"type": "thinking", "thinking": "", "signature": thought}, call("a")]}]));
    assert_eq!(signed[1].get("signature"), None, "its thought has one");
}

#[test]
fn results_keep_their_failure_their_pictures_and_their_call() {
    let picture = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QQ=="}});
    let page = json!({"type": "document", "source": {"type": "url", "media_type": "application/pdf", "url": "https://x.test/a"}});
    let call = json!({"role": "assistant", "content": [{"type": "tool_use", "id": "a", "name": "look", "input": {"p": 1}}]});
    let steps = steps_of(&json!([
        {"role": "user", "content": [{"type": "text", "text": ""}, page]}, call,
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "is_error": true,
            "content": [{"type": "text", "text": "seen"}, picture]}]},
    ]));
    assert_eq!(
        steps[0]["content"],
        json!([{"type": "document", "uri": "https://x.test/a", "mime_type": "application/pdf"}])
    );
    assert_eq!(steps[1]["arguments"], json!({"p": 1}));
    assert_eq!(
        steps[2],
        json!({"type": "function_result", "call_id": "a", "name": "look", "is_error": true, "result": [
            {"type": "text", "text": "seen"}, {"type": "image", "data": "QQ==", "mime_type": "image/png"}]})
    );
    let lost = with(&json!([{"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "ghost", "content": "x"}]}]));
    assert!(request(&lost, "m").unwrap_err().0.contains("ghost"));
}

#[test]
fn a_field_google_does_not_have_is_refused_and_never_dropped() {
    let hi = json!([{"role": "user", "content": "hi"}]);
    for (field, value) in [
        ("top_k", json!(4)),
        ("mcp_servers", json!([{}])),
        ("container", json!("c")),
        ("output_config", json!({"format": {"type": "json_schema"}})),
        (
            "tools",
            json!([{"type": "web_search_20250305", "name": "web_search"}]),
        ),
        ("tool_choice", json!({"type": "sometimes"})),
        ("messages", json!([])),
        ("messages", json!([{"role": "system", "content": "x"}])),
    ] {
        let mut body = with(&hi);
        body[field] = value;
        assert!(request(&body, "m").is_err(), "{field}");
    }
    let mut body = with(&hi);
    body["temperature"] = json!(0.5);
    body["stop_sequences"] = json!(["END"]);
    body["thinking"] = json!({"type": "disabled"});
    assert_eq!(
        request(&body, "m").unwrap()["generation_config"],
        json!({"max_output_tokens": 9, "temperature": 0.5, "stop_sequences": ["END"], "thinking_level": "low"})
    );
}
