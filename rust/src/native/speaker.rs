//! What a main agent says to the rest of the fleet and to the person, whichever harness it runs in:
//! one tool. The process that keeps the session's log speaks for it, and the
//! daemon, which knows all machines, answers.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use serde_json::{Map, Value, json};

use self::word::{Given, kept};
use super::gate::act::Act;
use super::gate::grants::command_in;
use super::mcp::Card;
use super::team::Team;
use super::tools::Cx;
use crate::model::pool::blocking;
use crate::session::block::Block;
use crate::session::journal::Journal;

pub mod word;

/// What the tool is called by, as a server would be.
pub const FLEET: &str = "fleet";

const TELL: &str = "tell";
const NOTE: &str = "note";
/// The person, among those who can be written to.
const OWNER: &str = "owner";
/// Leave that a session gives to one that it has started, in the words of the question.
const ALLOW: &str = "allow";
const FILES: &str = "files";
/// Why a command of another session is judged as one outside the fence: nothing here holds it.
const ELSEWHERE: &str = "a session that you started waits for leave to run it there";
const NOT_YOURS: &str = "Only the user can allow that. They have the question.";

static CARD: LazyLock<Card> = LazyLock::new(|| {
    // A test reads it.
    serde_json::from_str(include_str!("../../assets/fleet.json")).unwrap_or_default()
});

/// What it offers.
#[must_use]
pub fn card() -> Card {
    CARD.clone()
}

#[must_use]
pub fn offers(name: &str) -> bool {
    CARD.tool(name).is_some()
}

/// Those that `input` is for.
fn readers(input: &Value) -> Vec<&str> {
    match input.get("to") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    }
}

fn is_to_owner(name: &str, input: &Value) -> bool {
    name == TELL && readers(input).contains(&OWNER)
}

/// The paths that a word to other sessions or a note names.
fn files(name: &str, input: &Value) -> Vec<String> {
    let named = input.get(FILES).filter(|_| [TELL, NOTE].contains(&name));
    let named = named.cloned().map(serde_json::from_value);
    named.and_then(Result::ok).unwrap_or_default()
}

/// The command that `input` gives leave for: whoever gives it could have run it themselves.
fn leave(name: &str, input: &Value) -> Option<Act> {
    let words = input.get(ALLOW).filter(|_| name == TELL)?.as_str()?;
    let command = command_in(words).unwrap_or(words);
    Some(Act {
        is_unasked: true,
        ..Act::run(command, Some(ELSEWHERE.to_owned()))
    })
}

/// What a call does. What a session does that it starts is judged there, as here.
#[must_use]
pub fn acts(name: &str, input: &Value, cwd: &Path) -> Vec<Act> {
    if is_to_owner(name, input) {
        return Given::of(input).acts(cwd);
    }
    let tool = format!("{FLEET}.{name}");
    let own = Act::harmless("Fleet", json!({ "use": tool, "input": input }));
    let files = files(name, input);
    let reads = files.iter().map(|path| Act::read(path, cwd));
    reads.chain(leave(name, input)).chain([own]).collect()
}

/// The session that says it.
#[derive(Debug, Clone)]
pub struct Speaker {
    pub cwd: PathBuf,
    pub journal: Arc<Journal>,
    pub team: Arc<Team>,
    /// A gate of ours has judged [`acts`] before this speaks.
    pub is_judged: bool,
}

impl From<&Cx> for Speaker {
    /// For what the gate of this session has judged.
    fn from(cx: &Cx) -> Self {
        Self {
            cwd: cx.cwd.clone(),
            journal: Arc::clone(&cx.journal),
            team: Arc::clone(&cx.team),
            is_judged: true,
        }
    }
}

impl Speaker {
    /// For a session of a harness whose calls no gate of ours judges.
    #[must_use]
    pub fn unjudged(journal: &Arc<Journal>, team: Team) -> Self {
        Self {
            cwd: journal.opened().cwd.clone(),
            journal: Arc::clone(journal),
            team: Arc::new(team),
            is_judged: false,
        }
    }

    /// Say `input` with the call `name`; the answer, or why there is none.
    pub async fn says(&self, name: &str, input: &Value) -> Result<String, String> {
        if is_to_owner(name, input) {
            if readers(input).len() > 1 {
                let why =
                    "Write to the owner by themselves, and to sessions in a call of their own.";
                return Err(why.to_owned());
            }
            let (own, word) = (self.clone(), Given::of(input));
            return blocking(move || word.told(&own)).await;
        }
        if leave(name, input).is_some() && !self.is_judged {
            return Err(NOT_YOURS.to_owned());
        }
        let input = self.with_files(files(name, input), input).await?;
        let asked = Value::Object(Map::from_iter([(name.to_owned(), input)]));
        let own = &self.journal.opened().id;
        let said = self.team.fleet(own, &asked).await?;
        let text = said.get("said").and_then(Value::as_str);
        Ok(text.unwrap_or_default().to_owned())
    }

    /// The same for a call that came in at a door.
    pub async fn called(self, name: String, input: Value) -> Result<String, String> {
        self.says(&name, &input).await
    }

    /// The input with `named` as they are now, in place of their paths.
    async fn with_files(&self, named: Vec<String>, input: &Value) -> Result<Value, String> {
        let mut input = match input {
            Value::Null => json!({}),
            other => other.clone(),
        };
        if named.is_empty() {
            return Ok(input);
        }
        let own = self.clone();
        let read = move || named.iter().map(|path| kept(path, &own)).collect();
        let read: Result<Vec<Block>, String> = blocking(read).await;
        if let Some(input) = input.as_object_mut() {
            input.insert(FILES.to_owned(), json!(read?));
        }
        Ok(input)
    }
}

#[cfg(test)]
mod tests;
