//! What has to happen with one shared file.

use serde::{Deserialize, Serialize};

use super::list::{At, Written};

/// How a file was when this machine and the list last agreed on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreed {
    pub at: At,
    /// `None`: it was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// What was in a file that is put together before this machine changed it, the oldest first,
    /// since it last had what another one made: what both began from is among them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
}

/// So many of `before` are kept.
const KEPT: usize = 8;

impl Agreed {
    /// After this machine changed the file: what is to be known of what was before.
    #[must_use]
    pub fn and_before(self) -> Vec<String> {
        let mut before = self.before;
        before.extend(self.sha);
        if before.len() > KEPT {
            // The first is the one that another machine had for certain.
            before.remove(1);
        }
        before
    }

    /// What both versions were made from.
    #[must_use]
    pub fn base(&self, there: &Written) -> Option<&String> {
        let was = there.was.as_ref();
        let known = self.before.iter().chain(&self.sha);
        let exact = known.rev().find(|sha| Some(*sha) == was);
        exact.or_else(|| self.before.first().or(self.sha.as_ref()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Both have the same: remember it.
    Agree,
    /// Make this machine have what the list has. `lost`: what is here lost against it.
    Take {
        lost: bool,
    },
    /// Write what this machine has into the list, also that it has none any more.
    Give,
    /// Both changed it.
    Merge,
}

/// `here`: the hash of what this machine, `me`, has; `there`: what the list says.
#[must_use]
pub fn step(
    me: &str,
    here: Option<&str>,
    there: Option<&Written>,
    agreed: Option<&Agreed>,
) -> Step {
    let Some(there) = there else {
        return if here.is_some() {
            Step::Give
        } else {
            Step::Nothing
        };
    };
    if here == there.sha.as_deref() {
        let is_known = agreed.is_some_and(|agreed| agreed.at == there.at);
        return if is_known { Step::Nothing } else { Step::Agree };
    }
    match agreed {
        None => first(here, there),
        Some(agreed) => later(me, here, there, agreed),
    }
}

/// This machine and the list see each other's file for the first time.
fn first(here: Option<&str>, there: &Written) -> Step {
    match (here, &there.sha) {
        (None, _) => Step::Take { lost: false },
        (Some(_), Some(_)) => Step::Merge,
        // What was deleted goes; another file that has its name is a new one.
        (Some(_), None) if here == there.was.as_deref() => Step::Take { lost: false },
        (Some(_), None) => Step::Give,
    }
}

fn later(me: &str, here: Option<&str>, there: &Written, agreed: &Agreed) -> Step {
    // A version of this machine that the others did not know of is a change of its own.
    let is_heard = agreed.at.by != me || there.knows(&agreed.at);
    let is_unedited = here == agreed.sha.as_deref() && is_heard;
    let is_old = there.at == agreed.at;
    match (is_unedited, is_old) {
        (true, true) => Step::Nothing,
        (false, true) => Step::Give,
        (true, false) => Step::Take {
            lost: here.is_some() && there.over.as_ref() == Some(&agreed.at),
        },
        // What was edited on one side is kept over a deletion on the other.
        (false, false) => match (here, &there.sha) {
            (None, _) => Step::Take { lost: false },
            (_, None) => Step::Give,
            _ => Step::Merge,
        },
    }
}

#[cfg(test)]
#[path = "decide_tests.rs"]
mod tests;
