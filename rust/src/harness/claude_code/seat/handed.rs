//! What a project has taught, for a session whose loop is not ours: the rules that always hold and
//! the list of known facts as it starts, and every other rule when its subject comes up. Hooks of
//! ours hand it over, and nothing of Claude Code's own text or memory is touched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::harness::claude_code::text;
use crate::native::boot::Places;
use crate::native::boot::taught::{Entry, Taught};
use crate::native::opinion::rules::Book;
use crate::session::event::{Body, Call};

pub struct Handed {
    /// Said as a session starts, and again when it was folded up.
    first: Option<Body>,
    book: Book,
    root: PathBuf,
    /// What each agent of the session was told, by its id.
    told: BTreeMap<String, BTreeMap<String, Value>>,
}

impl Handed {
    /// `None` where there is nothing to hand over, or nobody has agreed to what the project
    /// brings along.
    #[must_use]
    pub fn read(at: &Places) -> Option<Self> {
        let mut taught = Taught::read(&at.own());
        // Nobody looks for a rule's sign there, so its text is told.
        taught.rules.append(&mut taught.silent);
        if (taught.rules.is_empty() && taught.memory.is_empty()) || !at.is_trusted() {
            return None;
        }
        let mut words = taught.applied("", &BTreeSet::new());
        let index = taught.index(&at.root);
        if !index.is_empty() {
            words.push_str("\n# What is known about this project\n\nEach line names a file: read it when its subject comes up.\n\n");
            words.push_str(&index);
        }
        let always = taught.rules.iter().filter(|r| r.when.is_none());
        let names: Vec<String> = always.map(Entry::place).collect();
        let first = (!words.trim().is_empty()).then(|| Body::Told {
            key: "taught".to_owned(),
            value: json!(names),
            text: words.trim().to_owned(),
            quoted: None,
        });
        Some(Self {
            first,
            book: Book::taught(&taught),
            root: at.root.clone(),
            told: BTreeMap::new(),
        })
    }

    /// As a session starts, or goes on with a new window: nothing was told yet.
    pub fn begin(&mut self) -> Vec<Body> {
        self.told.clear();
        self.first.iter().cloned().collect()
    }

    /// Before a tool runs.
    pub fn before(&mut self, event: &Value) -> Vec<Body> {
        let Some(call) = call_of(event) else {
            return vec![];
        };
        let agent = text(event, "agent_id").to_owned();
        let told = self.told.entry(agent).or_default();
        let cwd = Path::new(text(event, "cwd"));
        let bodies = self.book.told(&[call], cwd, &self.root, told);
        for body in &bodies {
            if let Body::Told { key, value, .. } = body {
                told.insert(key.clone(), value.clone());
            }
        }
        bodies
    }
}

/// The call as Native's own tools would have it.
fn call_of(event: &Value) -> Option<Call> {
    let input = event.get("tool_input")?;
    let (name, input) = match text(event, "tool_name") {
        "Bash" | "PowerShell" => ("shell", json!({ "run": text(input, "command") })),
        "NotebookEdit" => ("edit", json!({ "path": text(input, "notebook_path") })),
        "Edit" | "Write" | "MultiEdit" => ("edit", json!({ "path": text(input, "file_path") })),
        _ => return None,
    };
    Some(Call {
        id: text(event, "tool_use_id").into(),
        name: name.to_owned(),
        input,
    })
}

/// What the hook prints for the model to read; nothing when there is nothing to say.
#[must_use]
pub fn answer(event: &str, bodies: &[Body]) -> Vec<u8> {
    let words: Vec<&str> = bodies
        .iter()
        .filter_map(|body| match body {
            Body::Told { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if words.is_empty() {
        return vec![];
    }
    let said = json!({
        "hookEventName": event,
        "additionalContext": words.join("\n\n"),
    });
    json!({ "hookSpecificOutput": said })
        .to_string()
        .into_bytes()
}
