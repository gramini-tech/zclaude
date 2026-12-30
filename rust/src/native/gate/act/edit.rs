//! What each change of an `edit` writes.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Act, Kind, RUN, copy, real};
use crate::model::proc::sh_quote;
use crate::native::tools::{resolve, shown_path};

/// Those of `{changes: [..], then: ..}`.
#[must_use]
pub fn edits(input: &Value, cwd: &Path) -> Vec<Act> {
    let changes = input.get("changes").and_then(Value::as_array);
    let changes = changes.into_iter().flatten();
    let mut acts: Vec<Act> = changes.flat_map(|change| edit(change, cwd)).collect();
    if let Some(then) = input.get("then").and_then(Value::as_str) {
        let seconds = input.get("seconds").and_then(Value::as_f64);
        acts.push(Act::run(then, None).within(seconds));
    }
    acts
}

/// What one change of a call does; none for one that names no file.
fn edit(change: &Value, cwd: &Path) -> Vec<Act> {
    let word = |key: &str| change.get(key).and_then(Value::as_str);
    let Some(path) = word("path") else {
        return vec![];
    };
    let at = real(&resolve(cwd, path));
    let file = at.to_string_lossy().into_owned();
    let named = |path: &Path| sh_quote(&shown_path(cwd, path));
    let write = |tool: &str, input: Value| Act::new(tool, input, Kind::Write(at.clone()));
    if let Some(text) = change.get("create") {
        return vec![write(
            "Write",
            json!({ "file_path": file, "content": text }),
        )];
    }
    // Hooks know a move and a deletion as the command that does it. A move that says that the old
    // file goes is a move.
    if let Some(to) = word("move_to") {
        let to = real(&resolve(cwd, to));
        let command = format!("mv {} {}", named(&at), named(&to));
        return vec![write(RUN, json!({ "command": command })), arrived(to)];
    }
    if change.get("delete").and_then(Value::as_bool) == Some(true) {
        let command = format!("rm {}", named(&at));
        return vec![write(RUN, json!({ "command": command }))];
    }
    let mut given = json!({ "file_path": file });
    let known = [
        ("old", "old_string"),
        ("new", "new_string"),
        ("all", "replace_all"),
    ];
    copy(change, &mut given, &known);
    vec![write("Edit", given)]
}

/// Where a file is moved to is written too; hooks have seen it in the command.
fn arrived(to: PathBuf) -> Act {
    let given = json!({ "file_path": to.to_string_lossy(), "content": "" });
    Act::new("Write", given, Kind::Write(to))
}
