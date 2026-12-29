//! A search of the web on a plan. Its maker's servers search for its own program, so that program
//! is asked for one, and it is ended as soon as it has the results.

use serde_json::{Value, json};

use super::{PlanProgram, failed, refusal, text};
use crate::native::cancel::Cancel;
use crate::native::model::NoReply;

/// What the program calls the tool that searches.
pub(super) const TOOL: &str = "WebSearch";
/// How it says, among the results, that a search was not made.
const FAILED: &str = "Web search error: ";

impl PlanProgram {
    /// What a search for `query` found, as the blocks that the provider's own reply has.
    pub async fn search(mut self, query: &str, cancel: &Cancel) -> Result<Value, NoReply> {
        self.say(vec![json!({ "type": "text", "text": format!(
            "Call {TOOL} once, with exactly this query:\n{query}"
        ) })]);
        loop {
            let heard = tokio::select! {
                heard = self.program.heard.recv() => heard,
                () = cancel.cancelled() => return Err(NoReply::Cancelled(vec![])),
            };
            let Some(line) = heard else {
                let words = self.program.last_words();
                return Err(failed(&format!("Claude Code ended. {words}")));
            };
            let Ok(told) = serde_json::from_str(&line) else {
                continue;
            };
            // It begins once our tools' server has answered, here too.
            if text(&told, "type") == "control_request" {
                self.asks(&told);
            } else if let Some(end) = read(&told) {
                return end;
            }
        }
    }
}

/// What a line of its says of the search; none where it is about something else.
fn read(told: &Value) -> Option<Result<Value, NoReply>> {
    match text(told, "type") {
        "user" => {
            let results = told.pointer("/tool_use_result/results");
            Some(match results.and_then(Value::as_array) {
                Some(results) => Ok(json!({ "content": blocks(results) })),
                None => Err(failed(&said(told))),
            })
        }
        "result" => Some(Err(refusal(told))),
        _ => None,
    }
}

/// What it was told in place of results.
fn said(told: &Value) -> String {
    let content = told.pointer("/message/content/0/content");
    match content {
        Some(Value::String(words)) => words.clone(),
        other => other.map(Value::to_string).unwrap_or_default(),
    }
}

fn blocks(results: &[Value]) -> Vec<Value> {
    let found = |content: &Value| json!({ "type": "web_search_tool_result", "content": content });
    let one = |result: &Value| match result.as_str() {
        Some(words) => match words.strip_prefix(FAILED) {
            Some(code) => found(&json!({ "error_code": code })),
            None => json!({ "type": "text", "text": words }),
        },
        None => found(result.get("content").unwrap_or(&Value::Null)),
    };
    results.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_program_found_reads_as_a_reply_of_the_provider() {
        let line =
            |results: Value| json!({ "type": "user", "tool_use_result": { "results": results } });
        let pages = json!([{ "title": "A", "url": "https://a" }]);
        let some = json!([{ "tool_use_id": "s", "content": pages }, "It is so."]);
        assert_eq!(
            read(&line(some)).unwrap().unwrap()["content"],
            json!([
                { "type": "web_search_tool_result", "content": pages },
                { "type": "text", "text": "It is so." },
            ])
        );
        let none = read(&line(json!(["Web search error: max_uses_exceeded"])));
        assert_eq!(
            none.unwrap().unwrap()["content"][0]["content"]["error_code"],
            "max_uses_exceeded"
        );
    }

    #[test]
    fn a_search_that_the_program_did_not_make_is_a_failure() {
        let line = json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "is_error": true, "content": "not allowed here" }] } });
        let why = |line: &Value| match read(line) {
            Some(Err(NoReply::Failed(fault))) => fault.what,
            other => panic!("{other:?}"),
        };
        assert_eq!(why(&line), "not allowed here");
        let ended = json!({ "type": "result", "result": "I have no such tool." });
        assert_eq!(why(&ended), "I have no such tool.");
        assert!(read(&json!({ "type": "assistant" })).is_none());
    }
}
