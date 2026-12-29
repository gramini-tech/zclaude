//! Files that a call gave back, such as a PDF. The program takes no document as what came of a call,
//! and none that is sent while it waits for one. So the result says that the file follows, the
//! program is stopped as soon as it has the results, and the file is its next message.

use serde_json::{Value, json};

use super::{PlanProgram, text};

/// Before the files, in the message that brings them.
const HERE: &str = "What the calls gave back as files comes here. cdeck hands files over in this way, and nobody interrupted you: go on.";
/// In a result, in the place of its file.
const FOLLOWS: &str = "The file itself comes in the next message.";

#[derive(Default)]
pub(super) struct Files {
    /// The content of the message that brings them.
    content: Vec<Value>,
    /// The calls whose results the program has not taken yet.
    calls: Vec<String>,
    /// It was stopped, and the files are given once it says so.
    is_stopped: bool,
}

/// What a line of the program's means for the files.
enum Next {
    Nothing,
    /// It has all results: it is to stop.
    Stop,
    /// It has stopped.
    Give(Vec<Value>),
    /// It is about the reply that was stopped.
    Void,
}

impl Files {
    /// Take the files out of the results that the program is about to be given.
    pub(super) fn take_from(&mut self, results: &mut [Value]) {
        for result in results.iter_mut() {
            let parts = result.get_mut("content").and_then(Value::as_array_mut);
            for part in parts.into_iter().flatten() {
                if text(part, "type") == "document" {
                    let follows = json!({ "type": "text", "text": FOLLOWS });
                    self.content.push(std::mem::replace(part, follows));
                }
            }
        }
        if !self.content.is_empty() {
            let calls = results.iter().map(|result| text(result, "tool_use_id"));
            self.calls = calls.map(str::to_owned).collect();
        }
    }

    fn next(&mut self, line: &Value) -> Next {
        match text(line, "type") {
            "control_request" => Next::Nothing,
            "result" if self.is_stopped => {
                self.is_stopped = false;
                let here = json!({ "type": "text", "text": HERE });
                let files = self.content.drain(..);
                Next::Give(std::iter::once(here).chain(files).collect())
            }
            _ if self.is_stopped => Next::Void,
            "user" if !self.content.is_empty() => {
                let parts = line.pointer("/message/content").and_then(Value::as_array);
                let taken = |call: &String| {
                    let mut parts = parts.into_iter().flatten();
                    parts.any(|part| text(part, "tool_use_id") == call)
                };
                self.calls.retain(|call| !taken(call));
                self.is_stopped = self.calls.is_empty();
                if self.is_stopped {
                    Next::Stop
                } else {
                    Next::Nothing
                }
            }
            _ => Next::Nothing,
        }
    }
}

impl PlanProgram {
    /// See to the files that it is to get. Whether the line was about them alone.
    pub(super) fn hands_over(&mut self, line: &Value) -> bool {
        match self.files.next(line) {
            Next::Nothing => return false,
            Next::Stop => self.interrupt(),
            Next::Give(content) => self.tell(&content),
            Next::Void => {}
        }
        true
    }
}
