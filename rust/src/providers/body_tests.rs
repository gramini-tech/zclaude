//! The one-pass reader against the tree it replaced: every answer the same, on bodies as Claude
//! Code sends them and on thousands made at random, wrong types, repeated fields, escapes and
//! cache marks in odd places included. And edits put into the client's own bytes.

use super::*;
use serde_json::json;

/// The body's shape read off its tree, as routing did before 23 Dec 2026.
fn from_tree(body: &Value) -> Shape {
    fn hour(blocks: Option<&Value>) -> bool {
        blocks.and_then(Value::as_array).is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block.pointer("/cache_control/ttl").and_then(Value::as_str) == Some("1h")
                    || hour(block.get("content"))
            })
        })
    }
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let tools = body.get("tools").and_then(Value::as_array);
    let first = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|turns| {
            turns
                .iter()
                .find(|t| text(t.get("role")).as_deref() == Some("user"))
        });
    Shape {
        model: text(body.get("model")).unwrap_or_default(),
        max_tokens: body.get("max_tokens").and_then(Value::as_u64).unwrap_or(0),
        system: match body.get("system") {
            Some(Value::String(system)) => system.clone(),
            Some(Value::Array(blocks)) => blocks
                .iter()
                .map(|b| text(b.get("text")).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        },
        tools: tools.map_or(0, Vec::len),
        tool_names: tools
            .into_iter()
            .flatten()
            .filter_map(|t| text(t.get("name")))
            .filter(|n| !n.is_empty())
            .collect(),
        first_user: first.map(|turn| match turn.get("content") {
            Some(Value::String(said)) => vec![said.clone()],
            Some(Value::Array(blocks)) => blocks
                .iter()
                .filter(|b| text(b.get("type")).as_deref() == Some("text"))
                .filter_map(|b| text(b.get("text")))
                .collect(),
            _ => Vec::new(),
        }),
        user_id: text(body.pointer("/metadata/user_id")),
        safeguards: body.get("safeguards").is_some(),
        hour_cache: ["system", "tools", "messages"]
            .iter()
            .any(|field| hour(body.get(field))),
        foreign: body
            .get("messages")
            .is_some_and(crate::providers::origin::has_foreign),
        ..Shape::default()
    }
}

/// `shape` without what only the bytes can say.
fn plain(shape: &Shape) -> Shape {
    Shape {
        fields: None,
        model_at: None,
        thinking_at: None,
        ..shape.clone()
    }
}

/// Numbers from a seed: the same bodies every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[usize::try_from(self.roll(of.len() as u64)).unwrap()]
    }

    /// JSON text (not a tree, which could not repeat a field), made of the names routing reads.
    fn json(&mut self, depth: u64) -> String {
        const WORDS: [&str; 12] = [
            r#""user""#,
            r#""assistant""#,
            r#""text""#,
            r#""1h""#,
            r#""5m""#,
            r#""a \"b\" \n \u00e9 \ud83d\ude00""#,
            r#""""#,
            r#""us\u0065r""#,
            "null",
            "true",
            "-3",
            "4096",
        ];
        const NAMES: [&str; 17] = [
            "model",
            "max_tokens",
            "system",
            "tools",
            "messages",
            "metadata",
            "thinking",
            "safeguards",
            "role",
            "type",
            "text",
            "content",
            "cache_control",
            "ttl",
            "name",
            "user_id",
            r"r\u006fle",
        ];
        let size = self.roll(5);
        match if depth == 0 { 0 } else { self.roll(5) } {
            0 => {
                if self.roll(12) == 0 {
                    "2.5e3".to_owned()
                } else {
                    self.pick(&WORDS).to_owned()
                }
            }
            1 | 2 => {
                let items: Vec<String> = (0..size).map(|_| self.json(depth - 1)).collect();
                format!("[ {} ]", items.join(" , "))
            }
            _ => {
                let fields: Vec<String> = (0..=size)
                    .map(|_| format!("\"{}\" : {}", self.pick(&NAMES), self.json(depth - 1)))
                    .collect();
                format!("{{{}}}", fields.join(","))
            }
        }
    }
}

impl Dice {
    /// A list of blocks as a request has them, one field in four something else altogether.
    fn blocks(&mut self, depth: u64) -> String {
        let blocks: Vec<String> = (0..self.roll(4))
            .map(|_| {
                let fields: Vec<String> = (0..self.roll(6))
                    .map(|_| {
                        let odd = self.roll(4) == 0;
                        match self.roll(6) {
                            _ if odd => format!("\"name\":{}", self.json(1)),
                            0 => r#""role":"user""#.to_owned(),
                            1 => format!("\"type\":\"text\",\"text\":{}", self.json(0)),
                            2 => format!("\"text\":{}", self.json(0)),
                            3 => r#""cache_control":{"type":"ephemeral","ttl":"1h"}"#.to_owned(),
                            4 if depth > 0 => format!("\"content\":{}", self.blocks(depth - 1)),
                            _ => format!("\"content\":{}", self.json(1)),
                        }
                    })
                    .collect();
                format!("{{{}}}", fields.join(","))
            })
            .collect();
        format!("[{}]", blocks.join(","))
    }

    fn request(&mut self) -> String {
        let fields: Vec<String> = (0..self.roll(7))
            .map(|_| {
                let name = self.pick(&[
                    "model",
                    "system",
                    "tools",
                    "messages",
                    "metadata",
                    "max_tokens",
                    "thinking",
                ]);
                let value = match name {
                    "system" | "tools" | "messages" if self.roll(3) > 0 => self.blocks(2),
                    _ => self.json(2),
                };
                format!("\"{name}\":{value}")
            })
            .collect();
        format!("{{{}}}", fields.join(", "))
    }
}

#[test]
fn one_pass_answers_what_the_tree_did_on_random_bodies() {
    let mut dice = Dice(0x5eed_2026_1223);
    let (mut users, mut hours, mut late) = (0, 0, 0);
    for round in 0..12_000 {
        let text = if round % 10 == 0 {
            dice.json(3)
        } else {
            dice.request()
        };
        let tree: Value = serde_json::from_str(&text).unwrap();
        let body = Body::read(Bytes::from(text.clone())).unwrap();
        let expected = from_tree(&tree);
        assert_eq!(plain(&body.shape), expected, "{text}");
        assert_eq!(body.is_object(), tree.is_object(), "{text}");
        assert_eq!(body.thinking().as_ref(), tree.get("thinking"), "{text}");
        users += u32::from(expected.first_user.is_some_and(|t| !t.is_empty()));
        hours += u32::from(expected.hour_cache);
        // A first user turn that is not the first turn.
        late += u32::from(
            tree.pointer("/messages/0")
                .is_some_and(|t| t.get("role") != Some(&json!("user")))
                && expected_user(&tree),
        );
    }
    assert!(
        users > 60 && hours > 1_000 && late > 100,
        "the dice reach what they are for: {users} {hours} {late}"
    );
}

fn expected_user(tree: &Value) -> bool {
    from_tree(tree).first_user.is_some()
}

#[test]
fn a_request_as_claude_code_sends_it() {
    let body = json!({
        "model": "claude-opus-5-6[1m]", "max_tokens": 32000,
        "system": [{ "type": "text", "text": "You are" }, { "type": "text", "text": "Claude Code.", "cache_control": { "type": "ephemeral" } }],
        "tools": [{ "name": "Bash", "input_schema": { "properties": { "name": { "type": "string" } } } }, { "type": "x" }],
        "messages": [
            { "role": "user", "content": [{ "type": "text", "text": "hi" }, { "type": "image" }, { "type": "text", "text": "there" }] },
            { "role": "assistant", "content": "hello" },
            { "role": "user", "content": [{ "type": "tool_result", "content": [{ "type": "text", "text": "deep", "cache_control": { "ttl": "1h" } }] }] },
        ],
        "metadata": { "user_id": "{\"session_id\":\"s\"}" }, "stream": true,
    });
    let shape = Body::from(&body).shape;
    assert_eq!(plain(&shape), from_tree(&body));
    assert_eq!(shape.system, "You are\nClaude Code.");
    assert_eq!(
        (shape.tools, shape.tool_names),
        (2, vec!["Bash".to_owned()])
    );
    assert_eq!(shape.first_user.unwrap(), ["hi", "there"]);
    assert!(
        shape.hour_cache,
        "found in a tool result two levels down, past the first turn"
    );
}

#[test]
fn what_is_not_json_is_not_read_and_no_tree_is_built_unasked() {
    for text in ["", "{", "{\"model\":\"a\"} x", "{\"model\":}", "nope"] {
        assert!(Body::read(Bytes::from(text)).is_none(), "{text}");
    }
    let body = Body::from(&json!({ "model": "a", "messages": [] }));
    assert!(body.tree.get().is_none());
    assert_eq!(body.tree().unwrap()["model"], "a");
    assert!(body.tree.get().is_some());
}

/// The client's bytes, spaces and escapes and all, with only the asked values changed.
#[test]
fn edits_go_into_the_clients_own_bytes() {
    let read = |text: &'static str| Body::read(Bytes::from_static(text.as_bytes())).unwrap();
    let applied =
        |body: &Body, edits: &Edits| String::from_utf8(edits.apply(body).to_vec()).unwrap();
    let mut both = Edits::new();
    both.set(Field::Thinking, json!({ "type": "adaptive" }));
    both.set(Field::Model, json!("old"));
    both.set(Field::Model, json!("b"));
    assert_eq!(
        applied(
            &read(
                "{ \"model\" : \"A[1m]\",\n \"system\": \"\\u00e9 }\", \"thinking\": {\"type\":1} }\n"
            ),
            &both
        ),
        "{ \"model\" : \"b\",\n \"system\": \"\\u00e9 }\", \"thinking\": {\"type\":\"adaptive\"} }\n"
    );
    assert_eq!(
        applied(&read("{\"a\":1}"), &both),
        "{\"a\":1,\"thinking\":{\"type\":\"adaptive\"},\"model\":\"b\"}"
    );
    assert_eq!(
        applied(&read("{}"), &both),
        "{\"thinking\":{\"type\":\"adaptive\"},\"model\":\"b\"}"
    );
    let list = read("[{}]");
    assert_eq!(both.apply(&list), *list.raw(), "nothing to set in a list");
    let same = read("{\"model\":\"a\"}");
    assert_eq!(Edits::new().apply(&same).as_ptr(), same.raw().as_ptr());
}
