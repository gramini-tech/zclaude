//! The moments that a hook can be for, by Claude Code's names, and whose they are.

use serde_json::Value;

use super::super::act::Act;

pub const START: &str = "SessionStart";
pub const END: &str = "SessionEnd";
pub const PROMPT: &str = "UserPromptSubmit";
pub const EXPANSION: &str = "UserPromptExpansion";
pub const BEFORE: &str = "PreToolUse";
pub const AFTER: &str = "PostToolUse";
pub const AFTER_FAILURE: &str = "PostToolUseFailure";
pub const AFTER_ALL: &str = "PostToolBatch";
pub const PERMISSION: &str = "PermissionRequest";
pub const REFUSED: &str = "PermissionDenied";
pub const NOTICE: &str = "Notification";
pub const STOP: &str = "Stop";
pub const STOP_FAILURE: &str = "StopFailure";
pub const INTERRUPT: &str = "Interrupt";
pub const COMPACT: &str = "PreCompact";
pub const COMPACTED: &str = "PostCompact";
pub const INSTRUCTED: &str = "InstructionsLoaded";
pub const SETTINGS: &str = "ConfigChange";
pub const FILE: &str = "FileChanged";
pub const FOLDER: &str = "DirectoryAdded";
pub const LISTED: &str = "TaskCreated";
pub const DONE: &str = "TaskCompleted";
pub const ASKS: &str = "Elicitation";
pub const ANSWERED: &str = "ElicitationResult";
pub const SWITCH: &str = "PreModelSwitch";
pub const SWITCHED: &str = "PostModelSwitch";
const CHILD_START: &str = "SubagentStart";
const CHILD_STOP: &str = "SubagentStop";

/// Those whose hooks may say something to the model in plain words.
pub(super) const TELL_PLAINLY: [&str; 5] = [START, PROMPT, EXPANSION, COMPACT, SWITCHED];

/// One moment, as hooks are told of it.
#[derive(Clone, Copy)]
pub struct Moment<'a> {
    pub event: &'a str,
    /// What their matchers are about: a tool's name, or why a session started.
    pub subject: &'a str,
    /// The act that it is about.
    pub act: Option<&'a Act>,
    pub about: &'a Value,
}

impl<'a> Moment<'a> {
    /// One that is about no act.
    #[must_use]
    pub const fn of(event: &'a str, subject: &'a str, about: &'a Value) -> Self {
        Self {
            event,
            subject,
            act: None,
            about,
        }
    }
}

/// Which session it is, as hooks are told: they know a child as an agent of the session that
/// started it.
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub id: String,
    pub parent: Option<Parent>,
}

#[derive(Debug, Clone)]
pub struct Parent {
    pub id: String,
    /// The role that the child has there.
    pub role: String,
}

impl From<&str> for Who {
    fn from(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            parent: None,
        }
    }
}

impl Who {
    /// A moment of this session as hooks know it, with what their matchers are about. A child has
    /// no prompts of the person's, and its end is that of its work.
    pub(super) fn moment<'a>(
        &'a self,
        event: &'a str,
        subject: &'a str,
    ) -> Option<(&'a str, &'a str)> {
        let Some(parent) = &self.parent else {
            return Some((event, subject));
        };
        match event {
            START if subject == "compact" => None,
            START => Some((CHILD_START, &parent.role)),
            STOP | STOP_FAILURE => Some((CHILD_STOP, &parent.role)),
            PROMPT | END => None,
            _ => Some((event, subject)),
        }
    }

    /// The session's id as hooks know it.
    pub(super) fn session(&self) -> &str {
        self.parent.as_ref().map_or(&self.id, |parent| &parent.id)
    }
}
