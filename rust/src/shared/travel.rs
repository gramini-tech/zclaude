//! How names and contents are written for every machine: with `${HOME}` where this one has its home
//! directory, and without a key or a token.

use serde_json::{Map, Value};

use super::which::HOME;
use crate::harness::slug_of;

/// Variables that hold a login, or say where it is sent.
const LOGINS: [&str; 7] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "ZAI_API_KEY",
];
/// The settings with variables, wherever they stand.
const VARIABLES: &str = "env";

fn is_login(key: &str, name: &str) -> bool {
    key == VARIABLES && LOGINS.contains(&name)
}

/// The `value` of the setting `key` without this machine's logins.
#[must_use]
pub fn without_logins(key: &str, value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let others = map.iter().filter(|(name, _)| !is_login(key, name));
            let others = others.map(|(name, value)| (name.clone(), without_logins(name, value)));
            Value::Object(others.collect())
        }
        Value::Array(all) => all.iter().map(|one| without_logins("", one)).collect(),
        other => other.clone(),
    }
}

/// The `value` that came for the setting `key`, with the logins of `mine` in it again.
#[must_use]
pub fn with_logins_of(key: &str, value: &Value, mine: Option<&Value>) -> Value {
    let (Value::Object(map), Some(Value::Object(mine))) = (value, mine) else {
        return value.clone();
    };
    let all = map.iter();
    let all = all.map(|(name, value)| (name.clone(), with_logins_of(name, value, mine.get(name))));
    let mut all: Map<String, Value> = all.collect();
    let logins = mine.iter().filter(|(name, _)| is_login(key, name));
    all.extend(logins.map(|(name, value)| (name.clone(), value.clone())));
    Value::Object(all)
}

fn each_text(value: &Value, change: &impl Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(change(text)),
        Value::Object(map) => {
            let changed = map.iter().map(|(k, v)| (k.clone(), each_text(v, change)));
            Value::Object(changed.collect())
        }
        Value::Array(all) => all.iter().map(|one| each_text(one, change)).collect(),
        other => other.clone(),
    }
}

/// Whether a path goes on with `c`: `/Users/me` is not the home in `/Users/meg`.
fn is_of_a_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '+')
}

/// Whether a path begins with a drive of Windows, as `C:` is one.
fn is_on_a_drive(path: &str) -> bool {
    let mut begins = path.chars();
    begins.next().is_some_and(|c| c.is_ascii_alphabetic()) && begins.next() == Some(':')
}

/// The home directory of the person whose machine this is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeDir(String);

impl HomeDir {
    #[must_use]
    pub fn new(home: &str) -> Self {
        let mut home = home.trim_end_matches(['/', '\\']).to_owned();
        // A shell on Windows may write it with `/`.
        if is_on_a_drive(&home) {
            home = home.replace('/', "\\");
        }
        Self(home)
    }

    fn is_windows(&self) -> bool {
        is_on_a_drive(&self.0) || self.0.contains('\\')
    }

    /// `/` in place of `\` where that parts folders.
    fn forward(&self, path: &str) -> String {
        if self.is_windows() {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        }
    }

    /// The path of a file, or a command that begins with one, as every machine reads it.
    #[must_use]
    pub fn path_everywhere(&self, path: &str) -> String {
        let (given, home) = (self.forward(path), self.forward(&self.0));
        let below = given.strip_prefix(&*home);
        let below = below.filter(|_| !home.is_empty());
        match below.filter(|below| below.is_empty() || below.starts_with('/')) {
            // What follows a command stays as it was written.
            Some(below) if below.contains(char::is_whitespace) => {
                let below = path.get(home.len()..).unwrap_or_default();
                format!("{HOME}{below}")
            }
            Some(below) => format!("{HOME}{below}"),
            None => path.to_owned(),
        }
    }

    #[must_use]
    pub fn path_here(&self, path: &str) -> String {
        let Some(below) = path.strip_prefix(HOME) else {
            return path.to_owned();
        };
        if self.is_windows() && !below.contains(char::is_whitespace) {
            format!("{}{}", self.0, below.replace('/', "\\"))
        } else {
            format!("{}{below}", self.0)
        }
    }

    /// What a link leads to, as every machine reads it.
    #[must_use]
    pub fn link_everywhere(&self, target: &str) -> String {
        self.path_everywhere(&self.forward(target))
    }

    #[must_use]
    pub fn setting_everywhere(&self, value: &Value) -> Value {
        each_text(value, &|text| self.path_everywhere(text))
    }

    #[must_use]
    pub fn setting_here(&self, value: &Value) -> Value {
        each_text(value, &|text| match text.strip_prefix(HOME) {
            // It may be a command, and a shell on Windows drops each `\` of it.
            Some(below) if below.starts_with('/') => format!("{}{below}", self.forward(&self.0)),
            _ => self.path_here(text),
        })
    }

    fn text_everywhere(&self, text: &str) -> String {
        if self.0.is_empty() {
            return text.to_owned();
        }
        let mut parts = text.split(&*self.0);
        let mut all = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            let goes_on = part.starts_with(is_of_a_name);
            all.push_str(if goes_on { &self.0 } else { HOME });
            all.push_str(part);
        }
        all
    }

    /// The bytes of a file as every machine reads them. What is no text is not touched.
    #[must_use]
    pub fn bytes_everywhere(&self, bytes: Vec<u8>) -> Vec<u8> {
        match text_of(&bytes) {
            Some(text) => self.text_everywhere(text).into_bytes(),
            None => bytes,
        }
    }

    #[must_use]
    pub fn bytes_here(&self, bytes: &[u8]) -> Vec<u8> {
        match text_of(bytes) {
            Some(text) => text.replace(HOME, &self.0).into_bytes(),
            None => bytes.to_vec(),
        }
    }

    /// A path below `~/.claude`. A project's folder there is called after the project's path.
    #[must_use]
    pub fn name_everywhere(&self, path: &str) -> String {
        let home = slug_of(&self.0);
        let part = |part: &str| match part.strip_prefix(&*home) {
            Some(below) if !home.is_empty() => format!("{HOME}{below}"),
            _ => part.to_owned(),
        };
        path.split('/').map(part).collect::<Vec<_>>().join("/")
    }

    #[must_use]
    pub fn name_here(&self, name: &str) -> String {
        name.replace(HOME, &slug_of(&self.0))
    }
}

pub(super) fn text_of(bytes: &[u8]) -> Option<&str> {
    let is_text = !bytes.contains(&0);
    std::str::from_utf8(bytes).ok().filter(|_| is_text)
}
