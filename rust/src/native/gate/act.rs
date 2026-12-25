//! What a call does, one act at a time, in the words of Claude Code: hooks and permission rules
//! are written for its tools, and they judge ours by them.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::proc::sh_quote;
use crate::native::tools::{resolve, shown_path};

/// Its name for the tool that runs commands.
const RUN: &str = "Bash";

#[derive(Debug, Clone, PartialEq)]
pub struct Act {
    /// Claude Code's name for the tool.
    pub tool: String,
    /// The input as Claude Code would have it.
    pub input: Value,
    pub kind: Kind,
    /// Which of the call's operations it is, where a call has several.
    pub part: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// With links resolved, like every path here.
    Read(PathBuf),
    Write(PathBuf),
    Run {
        command: String,
        /// Why it has to run outside the fence.
        outside: Option<String>,
    },
    /// An address.
    Reach(String),
    /// A tool of somebody else's: what it touches is not known.
    Other,
}

impl Act {
    fn new(tool: &str, input: Value, kind: Kind) -> Self {
        Self {
            tool: tool.to_owned(),
            input,
            kind,
            part: 0,
        }
    }

    #[must_use]
    pub fn run(command: &str, outside: Option<String>) -> Self {
        Self::new(
            RUN,
            json!({ "command": command }),
            Kind::Run {
                command: command.to_owned(),
                outside,
            },
        )
    }

    #[cfg(test)]
    #[must_use]
    pub fn read(path: &str) -> Self {
        Self::new(
            "Read",
            json!({ "file_path": path }),
            Kind::Read(path.into()),
        )
    }

    #[cfg(test)]
    #[must_use]
    pub fn write(path: &str) -> Self {
        Self::new(
            "Write",
            json!({ "file_path": path }),
            Kind::Write(path.into()),
        )
    }

    #[must_use]
    pub fn reach(url: &str) -> Self {
        Self::new(
            "WebFetch",
            json!({ "url": url }),
            Kind::Reach(url.to_owned()),
        )
    }

    /// Something that touches nothing of the person's, for hooks to know of.
    #[must_use]
    pub fn harmless(tool: &str, input: Value) -> Self {
        Self::new(tool, input, Kind::Reach(String::new()))
    }

    #[must_use]
    pub fn other(tool: &str, input: Value) -> Self {
        Self::new(tool, input, Kind::Other)
    }

    /// The input with why it has to leave the fence, for who judges that.
    #[must_use]
    pub fn whole(&self) -> Value {
        let mut input = self.input.clone();
        if let Kind::Run {
            outside: Some(why), ..
        } = &self.kind
        {
            set(&mut input, "outside_the_fence_because", json!(why));
        }
        input
    }

    /// With what `given` says under our names, under theirs.
    #[must_use]
    pub fn with(mut self, given: &Value, names: &[(&str, &str)]) -> Self {
        copy(given, &mut self.input, names);
        self
    }
}

/// The acts in their order, each with its number.
#[must_use]
pub fn numbered(mut acts: Vec<Act>) -> Vec<Act> {
    for (n, act) in acts.iter_mut().enumerate() {
        act.part = n;
    }
    acts
}

fn set(input: &mut Value, key: &str, value: Value) {
    if let Some(all) = input.as_object_mut() {
        all.insert(key.to_owned(), value);
    }
}

fn copy(from: &Value, to: &mut Value, keys: &[(&str, &str)]) {
    for (ours, theirs) in keys {
        if let Some(value) = from.get(ours) {
            set(to, theirs, value.clone());
        }
    }
}

/// Those of a list of `{read: ..}`, `{find: ..}` and `{list: ..}`.
#[must_use]
pub fn looks(ops: &[Value], cwd: &Path) -> Vec<Act> {
    let path = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or(".").to_owned();
    ops.iter()
        .map(|op| {
            let (tool, named, keys): (_, _, &[(&str, &str)]) = if let Some(read) = op.get("read") {
                ("Read", path(read.get("path")), &[])
            } else if let Some(find) = op.get("find") {
                let keys: &[_] = &[("pattern", "pattern"), ("glob", "glob")];
                ("Grep", path(find.get("in")), keys)
            } else {
                ("Glob", path(op.pointer("/list/path")), &[])
            };
            // A kept output is the session's own.
            let at = if named.trim().starts_with('#') {
                cwd.to_owned()
            } else {
                real(&resolve(cwd, &named))
            };
            let key = if tool == "Read" { "file_path" } else { "path" };
            let mut given = json!({ key: at.to_string_lossy() });
            if let Some(find) = op.get("find") {
                copy(find, &mut given, keys);
            }
            if let Some(read) = op.get("read") {
                let from = read.get("from").and_then(Value::as_u64);
                if let Some(from) = from {
                    set(&mut given, "offset", json!(from));
                }
                if let Some(to) = read.get("to").and_then(Value::as_u64) {
                    let limit = (to + 1).saturating_sub(from.unwrap_or(1));
                    set(&mut given, "limit", json!(limit));
                }
            }
            if tool == "Glob" {
                set(&mut given, "pattern", json!("*"));
            }
            Act::new(tool, given, Kind::Read(at))
        })
        .collect()
}

/// Those of `{changes: [..], then: ..}`.
#[must_use]
pub fn edits(input: &Value, cwd: &Path) -> Vec<Act> {
    let changes = input.get("changes").and_then(Value::as_array);
    let mut acts = Vec::new();
    for change in changes.into_iter().flatten() {
        let Some(path) = change.get("path").and_then(Value::as_str) else {
            continue;
        };
        let at = real(&resolve(cwd, path));
        let file = at.to_string_lossy();
        let write = |tool: &str, input: Value| Act::new(tool, input, Kind::Write(at.clone()));
        if let Some(text) = change.get("create") {
            acts.push(write(
                "Write",
                json!({ "file_path": file, "content": text }),
            ));
        } else if change.get("delete").and_then(Value::as_bool) == Some(true) {
            // Hooks know a deletion as the command that does it.
            let command = format!("rm {}", sh_quote(&shown_path(cwd, &at)));
            acts.push(write(RUN, json!({ "command": command })));
        } else if let Some(to) = change.get("move_to").and_then(Value::as_str) {
            let to = real(&resolve(cwd, to));
            let command = format!(
                "mv {} {}",
                sh_quote(&shown_path(cwd, &at)),
                sh_quote(&shown_path(cwd, &to))
            );
            let input = json!({ "command": command });
            acts.push(write(RUN, input));
            // Where it goes is written too; hooks have seen it in the command.
            acts.push(Act::new(
                "Write",
                json!({ "file_path": to.to_string_lossy(), "content": "" }),
                Kind::Write(to),
            ));
        } else {
            let mut given = json!({ "file_path": file });
            copy(
                change,
                &mut given,
                &[
                    ("old", "old_string"),
                    ("new", "new_string"),
                    ("all", "replace_all"),
                ],
            );
            acts.push(write("Edit", given));
        }
    }
    if let Some(then) = input.get("then").and_then(Value::as_str) {
        acts.push(Act::run(then, None));
    }
    acts
}

/// Where a path leads when it goes through links; what does not exist yet stays as written.
#[must_use]
pub fn real(path: &Path) -> PathBuf {
    if let Ok(real) = crate::model::spelling::real(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) if !folder.as_os_str().is_empty() => real(folder).join(name),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::spelling::whole;

    #[test]
    fn each_operation_is_an_act_that_hooks_know() {
        let cwd = &PathBuf::from(whole("/work"));
        let seen = |name: &str, input: Value| -> Vec<(String, Value)> {
            let tool = crate::native::tools::find(name).unwrap();
            let acts = tool.acts(&input, cwd).into_iter();
            acts.map(|a| (a.tool, a.input)).collect()
        };
        assert_eq!(
            seen(
                "look",
                json!({"ops": [
                    {"read": {"path": "a", "from": 5, "to": 9}},
                    {"find": {"pattern": "x", "in": "src"}},
                    {"list": {"path": "."}}
                ]})
            ),
            [
                (
                    "Read".to_owned(),
                    json!({"file_path": whole("/work/a"), "offset": 5, "limit": 5})
                ),
                (
                    "Grep".to_owned(),
                    json!({"path": whole("/work/src"), "pattern": "x"})
                ),
                (
                    "Glob".to_owned(),
                    json!({"path": whole("/work"), "pattern": "*"})
                ),
            ]
        );
        let edits = seen(
            "edit",
            json!({"changes": [
                {"path": "a", "old": "x", "new": "y"},
                {"path": "it's", "delete": true},
                {"path": whole("/tmp0/c"), "create": "z"}
            ], "then": "make"}),
        );
        assert_eq!(
            edits[..3],
            [
                (
                    "Edit".to_owned(),
                    json!({"file_path": whole("/work/a"), "old_string": "x", "new_string": "y"})
                ),
                ("Bash".to_owned(), json!({"command": "rm 'it'\\''s'"})),
                (
                    "Write".to_owned(),
                    json!({"file_path": whole("/tmp0/c"), "content": "z"})
                ),
            ]
        );
        assert_eq!(edits[3], ("Bash".to_owned(), json!({"command": "make"})));
        assert_eq!(
            seen("shell", json!({"run": "ls", "seconds": 5})),
            [("Bash".to_owned(), json!({"command": "ls", "timeout": 5000}))]
        );
        assert_eq!(
            seen("more", json!({"use": "a.b", "input": {"k": 1}})),
            [("mcp__a__b".to_owned(), json!({"k": 1}))]
        );
    }
}
