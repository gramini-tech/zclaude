//! A command that an agent may not run and asks the person to: what they see before they agree, and
//! what they answer.

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::words::refused;
use super::{Ask, Want};
use crate::model::paths::hex;
use crate::session::block::{Block, Ref};

/// So much of a file is shown with the question.
const SHOWN: usize = 32 << 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub command: String,
    pub folder: String,
    /// The files that it names and that agents can write, as they were when it was asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Named>,
    /// The program in it that does what some file of the project says, which is not shown here.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub led_by_files: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub path: String,
    /// Its text, or the start of it; nothing where it is no text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    sum: String,
}

/// The text that `bytes` begin with, where they are text; the last character may be cut.
fn text_of(bytes: &[u8]) -> &str {
    let chunk = bytes.utf8_chunks().next();
    let text = chunk.filter(|chunk| bytes.len() - chunk.valid().len() < 4);
    text.map_or("", |chunk| chunk.valid())
}

impl Named {
    /// The file at `path`, if there is one that can be read.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        let mut file = std::fs::File::open(path).ok()?;
        let mut start = Vec::new();
        file.by_ref()
            .take(SHOWN as u64)
            .read_to_end(&mut start)
            .ok()?;
        let mut sum = Sha256::new_with_prefix(&start);
        // The rest is never held whole: it may be the image of a disk.
        let mut piece = vec![0; 64 << 10];
        while let n @ 1.. = file.read(&mut piece).ok()? {
            sum.update(piece.get(..n)?);
        }
        Some(Self {
            path: path.to_string_lossy().into_owned(),
            text: text_of(&start).to_owned(),
            sum: hex(&sum.finalize()),
        })
    }

    fn shown(&self) -> Vec<Block> {
        let text = (!self.text.is_empty()).then(|| code(&self.text, None, Some(&self.path)));
        // The last character may have been cut with the rest.
        let why = match self.text.len() {
            0 => Some("has no text to show"),
            n if n + 4 > SHOWN => Some("is longer; only its start is shown"),
            _ => None,
        };
        let why = why.map(|why| Block::text(format!("`{}` {why}.", self.path)));
        text.into_iter().chain(why).collect()
    }

    fn is_as_shown(&self) -> bool {
        Self::of(Path::new(&self.path)).is_some_and(|now| now == *self)
    }
}

impl Command {
    /// One that names no files.
    #[must_use]
    pub const fn bare(command: String, folder: String) -> Self {
        Self {
            command,
            folder,
            files: Vec::new(),
            led_by_files: String::new(),
        }
    }

    /// The first of its files that is not what the person has read.
    #[must_use]
    pub fn changed(&self) -> Option<&str> {
        let changed = self.files.iter().find(|file| !file.is_as_shown());
        changed.map(|file| file.path.as_str())
    }
}

/// `text`, in which what would not show has its number in its place: it could hide what runs.
fn with_hidden_shown(text: &str) -> String {
    let shown = text.chars().map(|c| match c {
        '\n' | '\t' => c.to_string(),
        c if c.is_control() || is_unseen(c) => format!("<U+{:04X}>", u32::from(c)),
        c => c.to_string(),
    });
    shown.collect()
}

/// Whether `c` is drawn as nothing, or turns the direction of what follows.
const fn is_unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0000}'..='\u{e0fff}')
}

fn code(text: &str, lang: Option<&str>, at: Option<&str>) -> Block {
    Block::Code {
        text: with_hidden_shown(text),
        lang: lang.map(str::to_owned),
        at: at.map(|path| Ref::File {
            path: path.to_owned(),
            line: None,
        }),
    }
}

impl Command {
    /// All that runs, as far as it is known: the command, where, and the files that it names.
    #[must_use]
    pub fn shown(&self) -> Vec<Block> {
        let whole = code(&self.command, Some("bash"), None);
        let place = Block::text(format!("In `{}`.", self.folder));
        let files = self.files.iter().flat_map(Named::shown);
        let led = Some(&self.led_by_files).filter(|program| !program.is_empty());
        let led = led.map(|program| {
            let text =
                format!("`{program}` does what the project's files say, which is not shown here.");
            Block::text(text)
        });
        let all = [whole, place].into_iter().chain(files).chain(led);
        all.collect()
    }
}

/// What the person does with such a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hands {
    /// It runs in this terminal of theirs. Only the daemon says so, which has started it.
    Run(String),
    /// Ask again, for this command: it was changed, or what it names.
    Command(String),
    Deny(String),
}

impl Hands {
    pub(super) fn of(answer: &Value) -> Option<Self> {
        let said: Self = serde_json::from_value(answer.clone()).ok()?;
        let is_blank = matches!(&said, Self::Command(command) if command.trim().is_empty());
        (!is_blank).then_some(said)
    }

    #[must_use]
    pub fn answer(&self) -> Value {
        json!(self)
    }

    pub(super) fn say(&self) -> String {
        match self {
            Self::Run(_) => "I run it in a terminal".to_owned(),
            Self::Command(command) => format!("`{command}`"),
            Self::Deny(why) => refused(why),
        }
    }
}

impl Ask {
    /// What an answer to [`Want::Run`] says. Anything else is a refusal.
    #[must_use]
    pub fn hands(&self, answer: &Value) -> Hands {
        let is_asked = matches!(self.want, Want::Run(_));
        let said = Hands::of(answer).filter(|_| is_asked);
        said.unwrap_or_else(|| Hands::Deny(String::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_another_than_was_shown_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("install.sh");
        std::fs::write(&at, "echo one").unwrap();
        let command = Command {
            command: "sudo ./install.sh".into(),
            folder: dir.path().to_string_lossy().into_owned(),
            files: Named::of(&at).into_iter().collect(),
            led_by_files: String::new(),
        };
        assert_eq!(command.files.first().unwrap().text, "echo one");
        assert_eq!(command.changed(), None);
        // What lies beyond the part that is shown counts as well.
        let long = "x".repeat(SHOWN);
        std::fs::write(&at, format!("{long}a")).unwrap();
        let long_one = Command {
            files: Named::of(&at).into_iter().collect(),
            ..command.clone()
        };
        std::fs::write(&at, format!("{long}b")).unwrap();
        assert_eq!(long_one.changed(), at.to_str());
        std::fs::remove_file(&at).unwrap();
        assert_eq!(command.changed(), at.to_str());
        assert_eq!(Named::of(&at), None);
    }

    #[test]
    fn only_a_clear_word_is_taken_for_one() {
        let command = Command {
            command: "sudo a".into(),
            folder: "/".into(),
            files: vec![],
            led_by_files: String::new(),
        };
        let ask = Ask::new("s".into(), "Run it?", Want::Run(command));
        let run = Hands::Run("t1".into());
        assert_eq!(run.answer(), json!({ "run": "t1" }));
        assert_eq!(ask.hands(&run.answer()), run);
        assert_eq!(ask.check(&run.answer()), Ok(()));
        for answer in [
            json!("yes"),
            json!({ "allow": 0 }),
            json!({ "run": 1 }),
            json!({ "command": " " }),
            json!({ "run": "a", "deny": "" }),
        ] {
            assert_eq!(ask.hands(&answer), Hands::Deny(String::new()), "{answer}");
            assert!(ask.check(&answer).is_err(), "{answer}");
        }
        let text = Ask::new("s".into(), "Which?", Want::Text);
        assert_eq!(text.hands(&run.answer()), Hands::Deny(String::new()));
    }
}
