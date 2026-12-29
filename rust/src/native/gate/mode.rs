//! How much a session may do without asking.

use serde_json::Value;

use crate::model::paths::Home;
use crate::native::boot::settings::{Level, Settings};
use crate::session::event::{Body, Event};
use crate::session::options::MODE;

/// Strictest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    /// Reads, and writes nothing but its plan.
    Plan,
    /// Asks before it changes a file or leaves the fence.
    Ask,
    /// Asks before it leaves the fence.
    Edits,
    /// What leaves the fence is checked by a model; the person is asked where none can.
    Auto,
    Bypass,
}

impl Mode {
    /// By our word or Claude Code's.
    #[must_use]
    pub fn of(word: &str) -> Option<Self> {
        Some(match word {
            "plan" => Self::Plan,
            "ask" | "claude" | "default" | "dontAsk" => Self::Ask,
            "edits" | "acceptEdits" => Self::Edits,
            "auto" => Self::Auto,
            "bypass" | "bypassPermissions" => Self::Bypass,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Auto => "auto",
            Self::Bypass => "bypass",
        }
    }

    /// Claude Code's word, for hooks.
    #[must_use]
    pub const fn theirs(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Ask => "default",
            Self::Edits => "acceptEdits",
            Self::Auto => "auto",
            Self::Bypass => "bypassPermissions",
        }
    }

    /// The one a session has: what was last set in it, else what the person chose for all. A
    /// project may only make it stricter.
    #[must_use]
    pub fn at_start(home: &Home, settings: &Settings, headless: bool, events: &[Event]) -> Self {
        if let Some(set) = events.iter().rev().find_map(set_by) {
            return set;
        }
        let of_layer = |level: Level| {
            let layer = settings.layers.iter().find(|l| l.level == level)?;
            let mode = layer.value.pointer("/permissions/defaultMode")?;
            Self::of(mode.as_str()?)
        };
        let own = Self::of(crate::model::settings::permission_mode(home));
        let own = own
            .filter(|m| *m != Self::Ask)
            .or_else(|| of_layer(Level::Person));
        let mut mode = [Level::Managed, Level::Session]
            .into_iter()
            .find_map(of_layer)
            .or(own)
            .unwrap_or(Self::Ask);
        if headless {
            // Nobody sits there to say yes to each edit, and each can be taken back.
            mode = mode.max(Self::Edits);
        }
        for level in [Level::Project, Level::Local] {
            mode = of_layer(level).map_or(mode, |theirs| mode.min(theirs));
        }
        mode
    }
}

/// What the person says to the model that checks calls in auto mode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Auto {
    /// Their words, by what they are about.
    pub text: Value,
    /// It is to see every command that changes something, also one that a rule allows.
    pub checks_all: bool,
}

impl Auto {
    /// From the person's own settings alone: a project does not say what may be done to them.
    #[must_use]
    pub fn of(settings: &Settings) -> Self {
        settings
            .persons("/autoMode")
            .map(Self::read)
            .unwrap_or_default()
    }

    fn read(said: &Value) -> Self {
        let lists = ["environment", "allow", "soft_deny", "hard_deny"];
        let words = lists.into_iter().filter_map(|name| {
            let all = said.get(name)?.as_array()?.iter().filter_map(Value::as_str);
            // That word stands for Claude Code's own list; ours is in what the model is told.
            let own: Vec<&str> = all.filter(|text| *text != "$defaults").collect();
            (!own.is_empty()).then(|| (name.to_owned(), own.into()))
        });
        Self {
            text: Value::Object(words.collect()),
            checks_all: said.get("classifyAllShell") == Some(&Value::Bool(true)),
        }
    }
}

/// The mode that this event sets.
#[must_use]
pub fn set_by(event: &Event) -> Option<Mode> {
    match &event.body {
        Body::Set { values } => Mode::of(values.get(MODE).and_then(Value::as_str)?),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::native::boot::testkit::scratch;

    #[test]
    fn a_project_makes_the_mode_stricter_and_never_looser() {
        let at = scratch("");
        let home = Home::at(at.places.root.join("deck"));
        let set = |file: &str, mode: &str| {
            let text = json!({"permissions": {"defaultMode": mode}}).to_string();
            if file == "person" {
                at.config("settings.json", &text);
            } else {
                at.work(".claude/settings.json", &text);
            }
        };
        let mode = |headless| {
            let settings = Settings::read(&at.places).unwrap();
            Mode::at_start(&home, &settings, headless, &[])
        };
        assert_eq!((mode(false), mode(true)), (Mode::Ask, Mode::Edits));
        set("person", "auto");
        assert_eq!(mode(false), Mode::Auto);
        set("project", "bypassPermissions");
        assert_eq!(mode(false), Mode::Auto);
        set("project", "plan");
        assert_eq!(mode(true), Mode::Plan);
    }
}
