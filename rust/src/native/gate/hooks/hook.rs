//! One hook as a settings file has it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use super::super::rules::Rule;
use super::moment::{BEFORE, END, INTERRUPT, PROMPT, SWITCH, SWITCHED};
use super::way::Way;
use crate::native::plugins::Plugin;

/// How long one may take that says nothing of it.
const LIMIT: Duration = Duration::from_mins(10);
/// The same where a person waits for it.
const LIMIT_IN_FRONT: Duration = Duration::from_secs(30);
/// The session is over: nobody waits longer for its hooks.
const LIMIT_AT_END: Duration = Duration::from_secs(5);
const WAITED_FOR: [&str; 4] = [PROMPT, INTERRUPT, SWITCH, SWITCHED];

#[derive(Debug, Clone)]
pub(super) enum Matcher {
    Any,
    Names(Vec<String>),
    Like(Regex),
}

impl Matcher {
    fn of(text: &str) -> Self {
        let is_name = |c: char| c.is_alphanumeric() || "_|,- ".contains(c);
        if matches!(text, "" | "*") {
            Self::Any
        } else if text.chars().all(is_name) {
            let names = text.split(['|', ',']).map(|name| name.trim().to_owned());
            Self::Names(names.collect())
        } else {
            Regex::new(text).map_or_else(|_| Self::Names(vec![text.to_owned()]), Self::Like)
        }
    }

    pub(super) fn fits(&self, subject: &str) -> bool {
        match self {
            Self::Any => true,
            // `Task` is the older name of `Agent`.
            Self::Names(names) => names
                .iter()
                .any(|n| n == subject || (n == "Task" && subject == "Agent")),
            Self::Like(like) => like.is_match(subject),
        }
    }
}

/// Whose a hook is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::native::gate) enum By {
    Settings,
    Plugin(Arc<Plugin>),
    /// A skill or a role, from this folder.
    Page(PathBuf),
}

impl By {
    /// The folders that a hook knows by a name, beside the project's.
    pub(super) fn folders(&self) -> Vec<(&'static str, &Path)> {
        match self {
            Self::Settings => vec![],
            Self::Plugin(plugin) => vec![
                ("CLAUDE_PLUGIN_ROOT", &plugin.at),
                ("CLAUDE_PLUGIN_DATA", &plugin.data),
            ],
            Self::Page(at) => vec![("CLAUDE_PLUGIN_ROOT", at), ("CLAUDE_SKILL_DIR", at)],
        }
    }

    /// What a plugin's hook knows of the person's settings of the plugin.
    pub(super) fn settings(&self) -> Vec<(String, String)> {
        match self {
            Self::Plugin(plugin) => plugin.variables(),
            _ => vec![],
        }
    }

    /// A text of the hook with the folders and settings in it that it names.
    pub(super) fn placed(&self, text: &str, root: &Path) -> String {
        let folders = [("CLAUDE_PROJECT_DIR", root)];
        let folders = folders.into_iter().chain(self.folders());
        let text = folders.fold(text.to_owned(), |text, (name, at)| {
            text.replace(&format!("${{{name}}}"), &at.to_string_lossy())
        });
        match self {
            Self::Plugin(plugin) => plugin.filled(&text),
            _ => text,
        }
    }
}

/// Whether the session waits for a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waits {
    Yes,
    /// What it says comes with a later request.
    No,
    /// The same, and where it refuses the model hears why at once.
    Wakes,
}

impl Waits {
    fn read(hook: &Value) -> Self {
        let is_on = |key: &str| hook.get(key).and_then(Value::as_bool) == Some(true);
        if is_on("asyncRewake") {
            Self::Wakes
        } else if is_on("async") {
            Self::No
        } else {
            Self::Yes
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Hook {
    pub event: String,
    pub matcher: Matcher,
    /// Only for calls that this permission rule describes.
    pub only: Option<Rule>,
    pub way: Way,
    limit: Duration,
    waits: Waits,
    /// What it is about does not happen where it fails.
    pub guards: bool,
    /// It has done its work once it ran.
    pub is_once: bool,
    pub by: By,
}

impl Hook {
    /// One hook of a settings file, or why it is not run here.
    pub(super) fn read(
        event: &str,
        matcher: &str,
        hook: &Value,
        (by, root): (&By, &Path),
    ) -> Result<Self, String> {
        let text = |key: &str| hook.get(key).and_then(Value::as_str);
        let is_once = hook.get("once").and_then(Value::as_bool) == Some(true);
        let way = Way::read(hook, &|text| by.placed(text, root))
            .map_err(|why| format!("A hook on {event} is left out: {why}."))?;
        let seconds = hook.get("timeout").and_then(Value::as_f64);
        let set = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok());
        let usual = way.limit().unwrap_or(if WAITED_FOR.contains(&event) {
            LIMIT_IN_FRONT
        } else {
            LIMIT
        });
        Ok(Self {
            event: event.to_owned(),
            matcher: Matcher::of(matcher),
            only: text("if").map(|rule| Rule::read(rule, root)),
            way,
            limit: set.unwrap_or(usual),
            waits: Waits::read(hook),
            guards: text("onFailure").map_or(event == BEFORE, |word| word == "block"),
            // Settings have no use for it, and Claude Code passes over it there.
            is_once: is_once && matches!(by, By::Page(_)),
            by: by.clone(),
        })
    }

    /// How long it may take.
    pub(super) fn time(&self) -> Duration {
        if self.event == END {
            self.limit.min(LIMIT_AT_END)
        } else {
            self.limit
        }
    }

    /// Whether the model hears at once where it refuses.
    pub(super) fn wakes(&self) -> bool {
        self.waits == Waits::Wakes
    }

    pub(super) fn is_waited_for(&self) -> bool {
        self.waits == Waits::Yes
    }

    /// What it is known by: the same one from two places runs once.
    pub(super) fn key(&self) -> String {
        format!(
            "{} {:?} {:?} {:?}",
            self.event, self.matcher, self.only, self.way
        )
    }
}
