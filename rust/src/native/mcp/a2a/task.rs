//! A task of an agent elsewhere: how it stands, and what came of it, as a tool's result.

use serde_json::{Map, Value, json};

use super::GRANT;
use crate::native::mcp::McpError;

/// The parts of a message, or of something that was made.
fn all(of: Option<&Value>) -> Vec<&Value> {
    let parts = of.and_then(|of| of.get("parts")?.as_array());
    parts.into_iter().flatten().collect()
}

/// How a task stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Working,
    Done,
    /// It failed, was called off, or was not taken on.
    Failed,
    /// It has a question.
    Asks,
    /// It needs a sign-in or a yes, which only the person can give.
    NeedsLeave,
}

pub struct Task {
    pub id: Option<String>,
    all: Value,
}

fn text<'a>(of: &'a Value, at: &str) -> Option<&'a str> {
    of.pointer(at).and_then(Value::as_str)
}

impl Task {
    /// What was answered: a task, or a word that needed none.
    pub fn of(mut said: Value) -> Self {
        let mut own = |key: &str| said.get_mut(key).map(Value::take);
        let all = own("task").or_else(|| own("message")).unwrap_or(said);
        let id = all.get("status").and_then(|_| text(&all, "/id"));
        Self {
            id: id.map(str::to_owned),
            all,
        }
    }

    fn stands(&self) -> Stands {
        let Some(state) = text(&self.all, "/status/state") else {
            return Stands::Done;
        };
        let state = state.trim_start_matches("TASK_STATE_").to_lowercase();
        match state.replace('-', "_").as_str() {
            "completed" => Stands::Done,
            "failed" | "canceled" | "rejected" => Stands::Failed,
            "input_required" => Stands::Asks,
            "auth_required" => Stands::NeedsLeave,
            _ => Stands::Working,
        }
    }

    /// What it is called, while it has something to do. One that needed the person has it again once
    /// they gave that.
    pub fn at_work(&self, is_granted: bool) -> Option<&str> {
        let is_so = match self.stands() {
            Stands::Working => true,
            Stands::NeedsLeave => is_granted,
            _ => false,
        };
        self.id.as_deref().filter(|_| is_so)
    }

    /// What names it, for whoever goes on with it.
    fn thread(&self) -> Value {
        let context = text(&self.all, "/contextId").map(|id| ("context", id));
        // One that is over takes nothing more: what is said next begins another in its conversation.
        let is_over = matches!(self.stands(), Stands::Done | Stands::Failed);
        let task = self.id.as_deref().filter(|_| !is_over);
        let task = task.map(|id| ("task", id));
        let both = context.into_iter().chain(task);
        both.map(|(name, id)| (name.to_owned(), Value::from(id)))
            .collect::<Map<_, _>>()
            .into()
    }

    /// What it made, else what it said last.
    fn parts(&self) -> Vec<&Value> {
        let made = self.all.get("artifacts").and_then(Value::as_array);
        let made = made.into_iter().flatten().flat_map(|one| all(Some(one)));
        let status = all(self.all.pointer("/status/message"));
        let known: Vec<&Value> = made.chain(status).chain(all(Some(&self.all))).collect();
        if !known.is_empty() {
            return known;
        }
        let history = self.all.get("history").and_then(Value::as_array);
        let mut history = history.into_iter().flatten().rev();
        let is_its = |said: &&Value| matches!(text(said, "/role"), Some("ROLE_AGENT" | "agent"));
        all(history.find(is_its))
    }

    fn result(&self, note: &str, is_error: bool) -> Value {
        let mut content: Vec<Value> = self.parts().into_iter().map(shown).collect();
        let thread = self.thread();
        let note = note.replace("{}", &thread.to_string());
        let has_thread = thread.as_object().is_some_and(|thread| !thread.is_empty());
        if has_thread && !note.is_empty() {
            content.push(json!({ "type": "text", "text": format!("[{note}]") }));
        }
        json!({ "content": content, "isError": is_error })
    }

    /// What is told of it as it stands.
    pub fn told(&self, is_granted: bool) -> Value {
        match self.stands() {
            Stands::Done => self.result("To go on with it: `thread` {}", false),
            Stands::Failed => self.result("It did not do it. To try again there: `thread` {}", true),
            Stands::Asks => self.result(
                "It needs this to go on. Answer with `message` and `thread` {}; what only the user can say, ask them.",
                false,
            ),
            Stands::NeedsLeave if !is_granted => leave(&self.parts(), &self.thread()),
            Stands::Working | Stands::NeedsLeave => self.result(
                "It is still at work. Look again later, with `thread` {} and no `message`",
                false,
            ),
        }
    }

    /// It is not known how it stands.
    pub fn lost(&self, why: &McpError) -> Value {
        let note = format!(
            "It is not heard any more: {why}. It may still be at work: look again later, with `thread` {{}} and no `message`"
        );
        self.result(&note, true)
    }
}

/// Have the person asked for what a task needs, which it says in `parts`.
fn leave(parts: &[&Value], thread: &Value) -> Value {
    let words = parts.iter().filter_map(|part| text(part, "/text"));
    let said = words.collect::<Vec<_>>().join("\n");
    let asked = json!({
        "message": format!("It needs a sign-in or a yes of yours to go on, and says:\n\n{said}\n\nSay yes once that is done."),
        "requestedSchema": { "type": "object", "properties": {} },
    });
    json!({
        "resultType": "input_required",
        "inputRequests": { GRANT: { "method": "elicitation/create", "params": asked } },
        "requestState": thread,
    })
}

/// What is told when the person did not give what it needs.
pub fn refused() -> Value {
    let text = "The user did not give it what it needs, so it was called off.";
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

/// A part of what an agent says or makes, as a tool's result has it.
fn shown(part: &Value) -> Value {
    if let Some(words) = text(part, "/text") {
        return json!({ "type": "text", "text": words });
    }
    if let Some(data) = part.get("data") {
        return json!({ "type": "text", "text": data.to_string() });
    }
    let file = part.get("file").unwrap_or(part);
    let of = |keys: [&str; 2]| keys.iter().find_map(|key| file.get(key)?.as_str());
    let name = of(["filename", "name"]).unwrap_or("a file");
    let kind = of(["mediaType", "mimeType"]).unwrap_or("application/octet-stream");
    match of(["raw", "bytes"]) {
        Some(data) if kind.starts_with("image/") => {
            json!({ "type": "image", "data": data, "mimeType": kind })
        }
        Some(data) => {
            json!({ "type": "resource", "resource": { "uri": name, "mimeType": kind, "blob": data } })
        }
        None => json!({ "type": "resource_link", "uri": of(["url", "uri"]), "name": name }),
    }
}
