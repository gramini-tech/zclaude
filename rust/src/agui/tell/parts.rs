//! What one event becomes, whatever was told before it.

use serde_json::{Value, json};

use super::stream::Stream;
use crate::agui::OURS;
use crate::agui::event::{Content, Kind, Object, Role};
use crate::agui::words;
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Call, Event, Part, RunEnd};
use crate::session::ids::{AskId, ItemId};

pub(super) fn said(id: &ItemId, by: &Author, content: &[Block], stream: &mut Stream) {
    let (role, name) = match by {
        Author::Owner { .. } => (Role::User, None),
        Author::Session { session } => (Role::User, Some(session.to_string())),
        Author::Peer(peer) => (Role::User, Some(peer.name.clone())),
        Author::Harness => (Role::System, Some(OURS.to_owned())),
    };
    let message_id = id.to_string();
    let start = Kind::TextMessageStart {
        message_id: message_id.clone(),
        role,
        name,
    };
    stream.mark(start, json!({ "by": by, "blocks": drawn(content) }));
    stream.say(Kind::TextMessageContent {
        message_id: message_id.clone(),
        delta: say_all(content),
    });
    stream.say(Kind::TextMessageEnd { message_id });
}

/// What is known of a reply beside its parts.
pub(super) fn marks_of(event: &Event, parts: &[Part]) -> Value {
    let Body::Replied {
        upto,
        stop,
        request,
        ..
    } = &event.body
    else {
        return Value::Null;
    };
    let hidden = parts
        .iter()
        .filter(|part| matches!(part, Part::RedactedThinking { .. }));
    let hidden = Some(hidden.count()).filter(|n| *n > 0);
    json!({ "upto": upto, "stop": stop, "request": request, "ms": event.ms, "hidden": hidden })
}

/// A whole call, told as `name` in `message`.
pub(super) fn called(
    call: &Call,
    (name, message): (&str, &str),
    marks: Value,
    stream: &mut Stream,
) {
    let tool_call_id = name.to_owned();
    let start = Kind::ToolCallStart {
        tool_call_id: tool_call_id.clone(),
        tool_call_name: call.name.clone(),
        parent_message_id: Some(message.to_owned()),
    };
    stream.mark(start, marks);
    stream.say(Kind::ToolCallArgs {
        tool_call_id: tool_call_id.clone(),
        delta: call.input.to_string(),
    });
    stream.say(Kind::ToolCallEnd { tool_call_id });
}

/// What came of a call that is told as `tool_call_id`.
pub(super) fn ran(event: &Event, tool_call_id: String, stream: &mut Stream) {
    let Body::Ran {
        how,
        shown,
        full,
        touched,
        ..
    } = &event.body
    else {
        return;
    };
    let said = [Some(say_all(shown)), words::ended(how)];
    let said = said.into_iter().flatten().filter(|text| !text.is_empty());
    let result = Kind::ToolCallResult {
        message_id: stream.name(),
        tool_call_id,
        content: Content::Words(said.collect::<Vec<_>>().join("\n")),
    };
    let touched = (!touched.is_empty()).then_some(touched);
    // Where it went wrong, the words say that too.
    let blocks = drawn(shown).or((*how != RunEnd::Ok).then_some(shown));
    let marks = json!({
        "how": how, "ms": event.ms, "full": full, "blocks": blocks, "touched": touched,
    });
    stream.mark(result, marks);
}

/// Say something as an activity: its fields, and its words.
pub(super) fn show(name: &str, kind: &str, mut content: Object, say: &str, stream: &mut Stream) {
    content.insert("say".to_owned(), say.into());
    let told = Kind::ActivitySnapshot {
        message_id: name.to_owned(),
        activity_type: format!("{OURS}.{kind}"),
        content,
        replace: None,
    };
    stream.mark(told, Value::Null);
}

/// Say an event as an activity of its own kind, with all its fields.
pub(super) fn show_all(event: &Event, say: &str, stream: &mut Stream) {
    show_with(event, Object::new(), say, stream);
}

/// The same with `more` than the event says itself.
pub(super) fn show_with(event: &Event, more: Object, say: &str, stream: &mut Stream) {
    let mut fields = object(serde_json::to_value(&event.body).unwrap_or_default());
    let kind = fields.remove("event");
    let kind = kind.as_ref().and_then(Value::as_str).unwrap_or("other");
    fields.extend(more);
    show(&stream.name(), kind, fields, say, stream);
}

pub(super) fn name_of(ask: &AskId) -> String {
    format!("ask.{ask}")
}

pub(super) fn object(value: Value) -> Object {
    match value {
        Value::Object(fields) => fields,
        _ => Object::new(),
    }
}

/// The blocks, where they are more than their words.
fn drawn(blocks: &[Block]) -> Option<&[Block]> {
    let is_plain = |block: &Block| matches!(block, Block::Text { .. });
    (!blocks.iter().all(is_plain)).then_some(blocks)
}
