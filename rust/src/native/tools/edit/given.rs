//! What a call of `edit` was given, made whole.

use serde_json::{Value, json};

use super::Edit;
use crate::native::opinion::Work;
use crate::native::tools::{Cx, Tool as _};
use crate::session::event::RunEnd;

/// Whether the call only says to make the one that was refused.
pub(super) fn is_again(input: &Value) -> bool {
    let is_said = input.get("again").and_then(Value::as_bool) == Some(true);
    is_said && input.get("changes").is_none() && input.get("path").is_none()
}

/// The last call to change files that was refused as a whole, where none was made since.
pub(super) fn refused(cx: &Cx) -> Option<Value> {
    let last = |work: &Work<'_>| {
        let edits = work.steps().iter().rev();
        let edits = edits.filter(|step| step.name == Edit.name());
        let mut refused = edits.take_while(|step| matches!(step.how, RunEnd::Denied(_)));
        let edit = refused.find(|step| !is_again(step.input))?;
        Some(edit.input.clone())
    };
    cx.past.with(cx, last).ok().flatten()
}

/// The input with its changes in a list, also when the model sent just one, and each with its path:
/// one without it is in the file of the change before it.
pub(super) fn listed(input: &Value) -> Value {
    let mut input = input.clone();
    if input.get("changes").is_none() && input.get("path").is_some() {
        let of_call = |key: &str| input.get(key).cloned().unwrap_or_default();
        return json!({ "then": of_call("then"), "seconds": of_call("seconds"), "changes": [input] });
    }
    match input.get_mut("changes") {
        Some(changes) if changes.is_object() => *changes = json!([changes.take()]),
        _ => {}
    }
    let mut last: Option<Value> = None;
    let changes = input.get_mut("changes").and_then(Value::as_array_mut);
    for change in changes.into_iter().flatten() {
        if let Some(path) = change.get("path") {
            last = Some(path.clone());
        } else if let (Some(path), Some(change)) = (&last, change.as_object_mut()) {
            change.insert("path".to_owned(), path.clone());
        }
    }
    input
}
