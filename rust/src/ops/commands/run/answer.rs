//! The answer of a run in a form that a program can read.

use serde_json::{Value, json};

use super::given::object;
use super::watch::Watch;
use crate::model::cli::CliError;
use crate::model::fits::misfits;

/// How often an answer that does not fit is asked for again.
pub(super) const TRIES: usize = 2;
/// How many misfits are named.
const NAMED: usize = 12;

/// The form that the answer is to have.
pub(super) struct Form(Value);

impl Form {
    pub(super) fn read(word: &str) -> Result<Self, CliError> {
        object(word, "--schema").map(Self)
    }

    /// What is said of it with the prompt.
    pub(super) fn wish(&self) -> String {
        format!(
            "\n\nWhen all is done, let your last message be one JSON value that fits this JSON Schema, with no word around it:\n{}",
            self.0
        )
    }

    /// The value in an answer, or what is wrong with it.
    pub(super) fn value(&self, answer: &str) -> Result<Value, String> {
        let value: Value = serde_json::from_str(bare(answer))
            .map_err(|error| format!("It is no JSON: {error}."))?;
        let wrong = misfits(&self.0, &value);
        if wrong.is_empty() {
            return Ok(value);
        }
        let named: Vec<String> = wrong.into_iter().take(NAMED).collect();
        Err(format!("It does not fit: {}.", named.join("; ")))
    }
}

/// What to say of an answer that does not fit.
pub(super) fn again(why: &str) -> String {
    format!("{why} Say the JSON value alone once more, so that it fits the schema.")
}

/// An answer without the fence that models like to put around it.
fn bare(answer: &str) -> &str {
    let text = answer.trim();
    let inside = text
        .strip_prefix("```")
        .and_then(|rest| rest.strip_suffix("```"));
    let inside = inside.and_then(|rest| rest.split_once('\n'));
    inside.map_or(text, |(_, inside)| inside.trim())
}

/// All of a run as one object.
pub(super) fn whole(
    session: &str,
    watch: &Watch,
    value: Option<&Value>,
    how: &str,
    seconds: u64,
) -> Value {
    let mut all =
        json!({ "session": session, "end": how, "answer": watch.answer(), "seconds": seconds });
    if let (Some(value), Some(all)) = (value, all.as_object_mut()) {
        all.insert("value".to_owned(), value.clone());
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_the_value_that_was_asked_for_or_says_what_is_wrong() {
        let form = Form::read(
            r#"{"type": "object", "required": ["n"], "properties": {"n": {"type": "integer"}}}"#,
        )
        .unwrap();
        assert!(form.wish().contains(r#""required":["n"]"#));
        assert_eq!(form.value("```json\n{\"n\": 3}\n```").unwrap()["n"], 3);
        assert_eq!(form.value(" {\"n\": 3} ").unwrap()["n"], 3);
        assert!(
            form.value("Here it is: 3")
                .unwrap_err()
                .starts_with("It is no JSON")
        );
        assert!(form.value("{}").unwrap_err().contains("has no \"n\""));
        assert!(Form::read("no/such/file.json").is_err());
    }
}
