//! What a child is held to: the paths it may change, the check it has to pass, and that no two at
//! work write the same files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::kinds::Kind;
use crate::native::gate::act::real;
use crate::native::opinion::is_scratch;
use crate::native::tools::{resolve, shown_path};
use crate::session::event::{Body, Event};
use crate::session::ids::SessionId;
use crate::session::list::{Added, How};
use crate::session::options::Chosen;
use crate::session::reading::{CHILD, Glance, Reading as _};

/// The fact in a child's log that says what it was started for.
pub const BRIEF: &str = "brief";
/// The fact in a child's log that says how the check of its brief ended.
pub const CHECKED: &str = "check";
/// That of a child without one, as hooks know it.
pub const PLAIN: &str = "general-purpose";
/// The kind that a child without a role is, where it changes nothing.
const LOOKER: &str = "Explore";
const PLANNER: &str = "Plan";
/// What a child was started for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub outcome: String,
    pub evidence: String,
    /// What it may change, from the session's folder.
    pub paths: Vec<String>,
    /// What its work is for; unknown in an older log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// A role that the person wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Where its role keeps notes, which it may change too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<PathBuf>,
    /// The strongest tier that it may go on at when its check fails, as the router placed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to: Option<String>,
}

/// Whether Claude Code has this role built in: whoever names it means a child without a role.
#[must_use]
pub fn is_built_in(role: &str) -> bool {
    is_looker(role) || role == PLAIN || role == "claude"
}

/// Whether a child of this role changes nothing.
#[must_use]
pub fn is_looker(role: &str) -> bool {
    role == LOOKER || role == PLANNER
}

impl Brief {
    /// Of a child's log; `None` for a session that a person started.
    #[must_use]
    pub fn of<'a>(events: impl IntoIterator<Item = &'a Event>) -> Option<Self> {
        events.into_iter().find_map(|event| match &event.body {
            Body::Told { key, value, .. } if key == BRIEF => {
                serde_json::from_value(value.clone()).ok()
            }
            _ => None,
        })
    }

    /// Whether it may change `path`. Drafts are no part of the work.
    #[must_use]
    pub fn covers(&self, path: &Path, cwd: &Path) -> bool {
        let shown = shown_path(cwd, path);
        let is_inside = |own: &String| path.starts_with(real(&resolve(cwd, own)));
        let is_noted = self
            .notes
            .as_ref()
            .is_some_and(|at| path.starts_with(real(at)));
        is_scratch(&shown) || is_noted || self.paths.iter().any(is_inside)
    }

    /// What roles.json knows it by: that says whose account it works on.
    #[must_use]
    pub fn agent(&self) -> &str {
        let kind = self.kind.map(Kind::as_str);
        self.role
            .as_deref()
            .or(kind)
            .unwrap_or_else(|| self.plain())
    }

    /// The type of child that it is for hooks, which know those of Claude Code.
    #[must_use]
    pub fn plain(&self) -> &str {
        let plain = if self.paths.is_empty() { LOOKER } else { PLAIN };
        self.role.as_deref().unwrap_or(plain)
    }

    /// The first thing its model is told, with `item`, the one that it was started for.
    #[must_use]
    pub fn told(&self, item: &Added) -> Body {
        let paths = if self.paths.is_empty() {
            "You change no file. With what you found outside the project give its address, and the version or date that it holds for.".to_owned()
        } else {
            format!(
                "You may change only {}; drafts go into tmp/.",
                self.paths.join(", ")
            )
        };
        let check = item.check().and_then(How::command);
        let check = check.map_or_else(String::new, |check| {
            format!(" When you say that you are done, `{check}` is run, and its end goes to whoever started you.")
        });
        Body::Told {
            key: BRIEF.to_owned(),
            value: json!(self),
            text: format!(
                "Another session has started you for one piece of its work and speaks to you as the user does. {paths} Git is its own to write: you commit nothing. You start no children. Keep the `status` of your item on the `list` current, beside calls that you make anyway: a few words on what is done and what is next. Whoever started you reads it at any time, and whoever takes the item over starts from it. What you cannot decide yourself you ask with `ask`: the session that started you is told, and so is the user. Your last message is your answer to it, and it sees nothing else of what you did: say what you found or changed, what you ran and how that ended, and what you did not verify.{check}{}{}{}",
                room(item),
                self.kind.map(how).unwrap_or_default(),
                settled(item).unwrap_or_default()
            ),
            quoted: None,
        }
    }
}

/// What product settled before anybody began.
#[must_use]
pub fn settled(item: &Added) -> Option<String> {
    let frame = item.frame.as_ref()?;
    Some(format!(
        "\n\nWhat product settled of the problem that this is a part of; what is out of its scope stays out:\n{frame}"
    ))
}

/// How much time and thought a child has for its item, and how it gets more.
fn room(item: &Added) -> String {
    let time = item.within_min.map(|min| format!("about {min} min"));
    let effort = item.effort.map(|effort| format!("{effort} effort"));
    let all: Vec<String> = time.into_iter().chain(effort).collect();
    let has = if all.is_empty() {
        String::new()
    } else {
        format!(
            " It was given {}: no limit, and running past it never makes the work done.",
            all.join(" and ")
        )
    };
    format!(
        "{has} If there is more in it than your brief says, `set` its `more` in the `list`: once, that gives you twice the time and more thought."
    )
}

/// How work of this kind is done well.
fn how(kind: Kind) -> String {
    format!("\n\n{kind}: {}", kind.told())
}

/// What each child was started to change, from its parent's log.
fn paths_of(events: &[&Event]) -> BTreeMap<SessionId, Vec<String>> {
    let given = events.iter().filter_map(|event| match &event.body {
        Body::Told { key, value, .. } => {
            let paths = value.get("paths")?.as_array()?.iter();
            let paths = paths.filter_map(Value::as_str).map(str::to_owned);
            Some((key.strip_prefix(CHILD)?.into(), paths.collect()))
        }
        _ => None,
    });
    given.collect()
}

/// The children at work, each with its outcome and what it may change.
#[must_use]
pub fn at_work(events: &[&Event]) -> Vec<(SessionId, String, Vec<String>)> {
    let mut paths = paths_of(events);
    if paths.is_empty() {
        return vec![];
    }
    let glance = Glance::of(events.iter().copied());
    let children = glance.children().iter().filter(|(_, child)| child.at_work);
    children
        .map(|(id, child)| {
            let own = paths.remove(id).unwrap_or_default();
            (id.clone(), child.outcome.clone(), own)
        })
        .collect()
}

/// Who else is at work on something of what a child is to change, when `child` is given `paths`, or
/// goes on with those it has. Two that write one file undo each other's work, and neither sees it.
#[must_use]
pub fn in_the_way(
    events: &[&Event],
    child: &SessionId,
    paths: Option<&[String]>,
    cwd: &Path,
) -> Option<String> {
    let own = paths.map_or_else(
        || paths_of(events).remove(child).unwrap_or_default(),
        <[String]>::to_vec,
    );
    let at = |path: &String| real(&resolve(cwd, path));
    let own: Vec<_> = own.iter().map(at).collect();
    let others = at_work(events).into_iter().filter(|(id, ..)| id != child);
    others.into_iter().find_map(|(id, outcome, theirs)| {
        let shared = theirs.iter().find(|path| {
            let path = at(path);
            own.iter()
                .any(|own| own.starts_with(&path) || path.starts_with(own))
        })?;
        Some(format!(
            "the child {id} is at work on {shared} ({outcome}), and two would undo each other's changes there"
        ))
    })
}

/// Each tier that a child worked at in its last turn, and whether its check passed there in the end.
#[must_use]
pub fn tries(events: &[&Event]) -> Vec<(String, bool)> {
    let mut chosen = Chosen::default();
    let tiers = events.iter().map(|event| {
        chosen.take(event);
        chosen.tier.clone().unwrap_or_default()
    });
    in_the_last_turn(events.iter().copied().zip(tiers))
}

/// The same, of events with the tier that the child worked at.
fn in_the_last_turn<'a>(events: impl Iterator<Item = (&'a Event, String)>) -> Vec<(String, bool)> {
    let (mut now, mut last) = (Vec::new(), Vec::new());
    for (event, tier) in events {
        match &event.body {
            Body::Told { key, value, .. } if key == CHECKED => {
                now.retain(|(at, _)| *at != tier);
                now.push((tier, value.get("ok") == Some(&Value::Bool(true))));
            }
            Body::Ended { .. } => last = std::mem::take(&mut now),
            _ => {}
        }
    }
    last
}

/// How the check of a child's brief ended last in a turn, which leaves its item `is_done` or not.
pub(super) fn checked(turn: &[&Event], check: &str, is_done: bool) -> String {
    let ended = turn.iter().rev().find_map(|event| match &event.body {
        Body::Told { key, value, .. } if key == CHECKED => value.get("ok")?.as_bool(),
        _ => None,
    });
    match ended.or(is_done.then_some(true)) {
        Some(true) => format!("its check `{check}` passed at the end"),
        Some(false) => format!("its check `{check}` failed at the end, so it is not done"),
        None => format!("its check `{check}` was not run"),
    }
}
