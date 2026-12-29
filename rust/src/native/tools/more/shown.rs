//! What comes back from a server, as blocks; and what a tool takes, for the model.

use base64::Engine as _;
use serde_json::Value;

use super::{Cx, Done, kept};
use crate::session::block::Block;
use crate::session::event::RunEnd;

/// What is shown of a result; all of it is a pile.
const SHOWN: usize = 16 * 1024;
/// A definition longer than this is shown without its descriptions.
const SCHEMA: usize = 4 * 1024;

/// A tool's input for the model: whole, or without its words when they are many.
pub fn schema(input: &Value) -> String {
    let whole = input.to_string();
    if whole.len() <= SCHEMA {
        return whole;
    }
    let mut bare = input.clone();
    strip(&mut bare);
    let bare = bare.to_string();
    let cut = bare.floor_char_boundary(SCHEMA);
    bare.get(..cut).unwrap_or_default().to_owned()
}

fn strip(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            // A property may itself be called `description`: that one is a table.
            if fields.get("description").is_some_and(Value::is_string) {
                fields.shift_remove("description");
            }
            fields.values_mut().for_each(strip);
        }
        Value::Array(all) => all.iter_mut().for_each(strip),
        _ => {}
    }
}

/// The parts of a result, as they are taken apart.
struct Parts<'a> {
    cx: &'a Cx,
    words: String,
    images: Vec<Block>,
}

fn text<'a>(of: &'a Value, pointer: &str) -> Option<&'a str> {
    of.pointer(pointer).and_then(Value::as_str)
}

impl Parts<'_> {
    fn say(&mut self, words: &str) {
        self.words.push_str(words);
        self.words.push('\n');
    }

    /// Bytes: a picture is shown, everything else is kept and named.
    fn bytes(&mut self, data: &str, kind: &str) {
        let bytes = base64::engine::general_purpose::STANDARD.decode(data);
        let Some(bytes) = bytes.ok() else {
            return self.say("[something that cannot be read]");
        };
        match self.cx.piles.keep(&bytes) {
            Ok(pile) if kind.starts_with("image/") => self.images.push(Block::Image {
                pile,
                alt: "a picture from the tool".to_owned(),
            }),
            Ok(pile) => {
                let at = self.cx.piles.path(&pile).unwrap_or_default();
                self.say(&format!(
                    "[{kind}, {} bytes, in {}]",
                    bytes.len(),
                    at.display()
                ));
            }
            Err(error) => self.say(&format!("[{kind}, not kept: {error}]")),
        }
    }

    /// What a resource holds.
    fn resource(&mut self, resource: &Value) {
        let kind = text(resource, "/mimeType").unwrap_or("application/octet-stream");
        match (text(resource, "/text"), text(resource, "/blob")) {
            (Some(words), _) => self.say(words),
            (None, Some(blob)) => self.bytes(blob, kind),
            (None, None) => self.say(text(resource, "/uri").unwrap_or_default()),
        }
    }

    fn take(&mut self, part: &Value) {
        let kind = text(part, "/mimeType");
        match text(part, "/type") {
            Some(what @ ("image" | "audio")) => {
                let usual = if what == "image" {
                    "image/png"
                } else {
                    "audio/wav"
                };
                self.bytes(
                    text(part, "/data").unwrap_or_default(),
                    kind.unwrap_or(usual),
                );
            }
            Some("resource") => self.resource(part.get("resource").unwrap_or(part)),
            Some("resource_link") => self.link(part, "/uri"),
            _ => self.say(text(part, "/text").unwrap_or_default()),
        }
    }

    /// A line for something that can be read by its address.
    fn link(&mut self, link: &Value, uri: &str) {
        let of = |key: &str| text(link, key).unwrap_or_default();
        let about = of("/description");
        let name = text(link, "/title").unwrap_or_else(|| of("/name"));
        let words = format!("{}  {name}: {about}", of(uri));
        self.say(words.trim_end().trim_end_matches(':'));
    }
}

/// The text of messages that a server has ready, each with who says it where it is not the person.
pub fn said_in(result: &Value, cx: &Cx) -> Vec<Block> {
    let mut parts = Parts {
        cx,
        words: String::new(),
        images: vec![],
    };
    let messages = result.get("messages").and_then(Value::as_array);
    for message in messages.into_iter().flatten() {
        if text(message, "/role") == Some("assistant") {
            parts.say("[As you answered before:]");
        }
        parts.take(message.get("content").unwrap_or(&Value::Null));
    }
    let mut blocks = vec![Block::text(parts.words.trim_end())];
    blocks.extend(parts.images);
    blocks
}

/// A result as blocks: of a tool, of a resource, or a list of resources.
pub fn shown(result: &Value, cx: &Cx) -> Done {
    let mut parts = Parts {
        cx,
        words: String::new(),
        images: vec![],
    };
    let list = |key: &str| {
        result
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    list("content").for_each(|part| parts.take(part));
    list("contents").for_each(|resource| parts.resource(resource));
    list("resources").for_each(|resource| parts.link(resource, "/uri"));
    list("templates").for_each(|made| parts.link(made, "/uriTemplate"));
    if parts.images.is_empty()
        && parts.words.trim().is_empty()
        && let Some(data) = result.get("structuredContent")
    {
        parts.words = data.to_string();
    }
    let (words, full) = kept(cx, parts.words.trim_end(), SHOWN);
    let words = (!words.is_empty()).then(|| Block::text(words));
    let blocks = words.into_iter().chain(parts.images).collect();
    let how = if result.get("isError").and_then(Value::as_bool) == Some(true) {
        RunEnd::Failed { exit: None }
    } else {
        RunEnd::Ok
    };
    Done {
        how,
        full,
        ..Done::ok(blocks)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::cx;
    use super::*;
    use crate::session::block::say_all;
    use serde_json::json;

    #[test]
    fn a_large_definition_loses_its_words_and_keeps_its_fields() {
        let input = json!({"properties": {
            "description": {"type": "string", "description": "x".repeat(5000)}
        }});
        assert_eq!(
            schema(&input),
            r#"{"properties":{"description":{"type":"string"}}}"#
        );
    }

    #[test]
    fn whatever_a_server_gives_back_is_words_a_picture_or_a_file() {
        let (_dir, cx) = cx();
        let result = json!({ "content": [
            { "type": "text", "text": "here" },
            { "type": "image", "data": "aW1n", "mimeType": "image/png" },
            { "type": "audio", "data": "c291bmQ=", "mimeType": "audio/ogg" },
            { "type": "resource", "resource": { "uri": "a://b", "text": "inside" } },
            { "type": "resource_link", "uri": "a://c", "name": "c", "description": "the third" },
        ] });
        let done = shown(&result, &cx);
        let words = say_all(&done.shown);
        assert!(
            words.starts_with("here\n[audio/ogg, 5 bytes, in "),
            "{words}"
        );
        assert!(words.contains("inside\na://c  c: the third"), "{words}");
        assert!(matches!(done.shown.get(1), Some(Block::Image { .. })));
        let list = json!({ "resources": [{ "uri": "a://1", "name": "one" }],
            "templates": [{ "uriTemplate": "a://{n}", "name": "any" }] });
        assert_eq!(
            say_all(&shown(&list, &cx).shown),
            "a://1  one\na://{n}  any"
        );
        let prompt = json!({ "messages": [
            { "role": "assistant", "content": { "type": "text", "text": "yes" } },
            { "role": "user", "content": { "type": "text", "text": "go" } },
        ] });
        assert_eq!(
            say_all(&said_in(&prompt, &cx)),
            "[As you answered before:]\nyes\ngo"
        );
    }
}
