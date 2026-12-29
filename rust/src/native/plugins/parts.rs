//! The pages of a plugin: those in the usual folders, and those that its manifest names.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::Plugin;
use super::source::inside;
use crate::native::boot::markdown_in;
use crate::native::boot::settings::json_file;
use crate::native::boot::skills::pages::{commands_in, skills_in};
use crate::session::event::Fault;

/// What a marketplace may add to a plugin that has a manifest of its own.
const ADDED: [&str; 5] = ["skills", "commands", "agents", "hooks", "outputStyles"];
/// One entry, or each of a list.
pub(super) fn each(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(all)) => all.iter().collect(),
        Some(one) => vec![one],
    }
}

/// The manifest `own`, with what the marketplace's `entry` adds; without one, the entry is it.
pub(super) fn as_one(own: Option<Value>, entry: Option<&Value>) -> Value {
    let Some(Value::Object(mut own)) = own else {
        return entry.cloned().unwrap_or_default();
    };
    let adds = entry.filter(|entry| entry.get("strict") != Some(&json!(false)));
    let more = ADDED
        .iter()
        .filter_map(|key| Some((*key, adds?.get(*key)?)));
    for (key, more) in more {
        let both = each(own.get(key)).into_iter().chain(each(Some(more)));
        let both = both.cloned().collect();
        own.insert(key.to_owned(), Value::Array(both));
    }
    Value::Object(own)
}

impl Plugin {
    /// The files and folders that the manifest names under `key`, as far as they are its own.
    fn named(&self, key: &str) -> Option<Vec<PathBuf>> {
        let all = each(Some(self.says.get(key)?)).into_iter();
        let all = all.filter_map(|path| self.place(path.as_str()?));
        Some(all.collect())
    }

    fn place(&self, path: &str) -> Option<PathBuf> {
        let at = self.at.join(inside(path)?);
        at.exists().then_some(at)
    }

    pub(super) fn file(&self, path: &str) -> Result<Option<Value>, Fault> {
        inside(path).map_or(Ok(None), |path| json_file(&self.at.join(path)))
    }

    /// Its skills: the name of each, and its page.
    #[must_use]
    pub fn skills(&self) -> Vec<(String, PathBuf)> {
        let usual = (!self.has_named_skills).then(|| self.at.join("skills"));
        let named = self.named("skills").unwrap_or_default();
        let folders = usual.into_iter().chain(named);
        let mut all: Vec<_> = folders.flat_map(|folder| skills_in(&folder)).collect();
        // One that is nothing but a skill.
        let page = self.at.join("SKILL.md");
        if all.is_empty() && page.is_file() {
            all.push((self.name.clone(), page));
        }
        all.sort();
        all.dedup();
        all
    }

    /// Its commands, in the same way.
    #[must_use]
    pub fn commands(&self) -> Vec<(String, PathBuf)> {
        if let Some(Value::Object(by_name)) = self.says.get("commands") {
            let one = |(name, says): (&String, &Value)| {
                let page = self.place(says.get("source")?.as_str()?)?;
                Some((name.clone(), page))
            };
            return by_name.iter().filter_map(one).collect();
        }
        let named = self.named("commands");
        let folders = named.unwrap_or_else(|| vec![self.at.join("commands")]);
        folders.iter().flat_map(|at| commands_in(at)).collect()
    }

    /// The pages in what is named under `key`, or in the folder that is usual for them.
    fn pages(&self, key: &str, usual: &str) -> Vec<PathBuf> {
        let named = self.named(key);
        let all = named.unwrap_or_else(|| vec![self.at.join(usual)]);
        let pages = |at: PathBuf| {
            if at.is_file() {
                vec![at]
            } else {
                markdown_in(&at)
            }
        };
        all.into_iter().flat_map(pages).collect()
    }

    #[must_use]
    pub fn agents(&self) -> Vec<PathBuf> {
        self.pages("agents", "agents")
    }

    #[must_use]
    pub fn styles(&self) -> Vec<PathBuf> {
        self.pages("outputStyles", "output-styles")
    }
}
