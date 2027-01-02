//! What a call does, one act at a time, in the words of Claude Code: hooks and permission rules
//! are written for its tools, and they judge ours by them.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::native::tools::resolve;
use crate::native::tools::shell::whole_seconds;

mod edit;
mod look;

pub use self::edit::edits;
pub use self::look::looks;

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
    /// It is only written down now, and run once the work is done.
    pub is_later: bool,
    /// Leave for it is never asked of the person: they have that question already.
    pub is_unasked: bool,
    /// The person can run it in the agent's place, and the call is answered with that.
    pub can_be_handed: bool,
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
    #[must_use]
    pub fn new(tool: &str, input: Value, kind: Kind) -> Self {
        Self {
            tool: tool.to_owned(),
            input,
            kind,
            part: 0,
            is_later: false,
            is_unasked: false,
            can_be_handed: false,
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

    /// The command that is to show that something is done, when it is.
    #[must_use]
    pub fn check(command: &str) -> Self {
        Self {
            is_later: true,
            ..Self::run(command, None)
        }
    }

    /// With the time that is waited for it, where one was given.
    #[must_use]
    pub fn within(self, seconds: Option<f64>) -> Self {
        let Some(seconds) = seconds else {
            return self;
        };
        let limit = json!({ "ms": whole_seconds(seconds) * 1000 });
        self.with(&limit, &[("ms", "timeout")])
    }

    /// `path` as a call has it that is made in `cwd`.
    #[must_use]
    pub fn read(path: &str, cwd: &Path) -> Self {
        let at = real(&resolve(cwd, path));
        let input = json!({ "file_path": at.to_string_lossy() });
        Self::new("Read", input, Kind::Read(at))
    }

    /// `path` as it is written, on whatever system.
    #[cfg(test)]
    #[must_use]
    pub fn reads(path: &str) -> Self {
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
            ], "then": "make", "seconds": 300}),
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
        assert_eq!(
            edits[3],
            (
                "Bash".to_owned(),
                json!({"command": "make", "timeout": 300_000})
            )
        );
        let moved = json!({"changes": [{"path": "a", "move_to": "b", "delete": true}]});
        let by = ("Bash".to_owned(), json!({"command": "mv 'a' 'b'"}));
        assert_eq!(seen("edit", moved).first(), Some(&by));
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
