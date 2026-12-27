//! What a piece of work is for. Its kind says on whose account it is done, on which model it
//! starts, whether it changes files and what shows that it is done. An account keeps one of the
//! few roles that a person gives out; each kind belongs to one of them, and `roles.json` may say
//! otherwise for each.

use serde::{Deserialize, Serialize};

use super::roles::Role;
use super::tiers::Tier;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Research,
    Exploration,
    Planning,
    Design,
    Development,
    Debugging,
    Refactoring,
    Testing,
    Review,
    Documentation,
    Benchmarking,
    Data,
    Operations,
}

/// What is known of a kind: one row of the table in `docs/tasks.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub word: &'static str,
    pub is_for: &'static str,
    pub role: Role,
    pub starts_at: Tier,
    pub changes_files: bool,
    /// What shows that it is done; told when an item of the kind starts.
    pub shown_by: &'static str,
}

const fn row(
    word: &'static str,
    is_for: &'static str,
    (role, starts_at): (Role, Tier),
    changes_files: bool,
    shown_by: &'static str,
) -> Row {
    Row {
        word,
        is_for,
        role,
        starts_at,
        changes_files,
        shown_by,
    }
}

impl Kind {
    pub const ALL: [Self; 13] = [
        Self::Research,
        Self::Exploration,
        Self::Planning,
        Self::Design,
        Self::Development,
        Self::Debugging,
        Self::Refactoring,
        Self::Testing,
        Self::Review,
        Self::Documentation,
        Self::Benchmarking,
        Self::Data,
        Self::Operations,
    ];

    #[must_use]
    pub const fn row(self) -> Row {
        const CODING: (Role, Tier) = (Role::Coding, Tier::T3);
        const READING: (Role, Tier) = (Role::Researcher, Tier::T3);
        match self {
            Self::Research => row(
                "research",
                "facts from outside: documentation, versions, issues, papers",
                READING,
                false,
                "each fact with its address and date; look it up rather than remember it",
            ),
            Self::Exploration => row(
                "exploration",
                "how this project or machine is now",
                READING,
                false,
                "file and line, or the command that shows it",
            ),
            Self::Planning => row(
                "planning",
                "what to do, and in which order",
                (Role::Master, Tier::T2),
                false,
                "its steps are items on the list, each with its kind, its check and what it needs",
            ),
            Self::Design => row(
                "design",
                "how something looks and is used",
                CODING,
                true,
                "a picture of it in the running app",
            ),
            Self::Development => row(
                "development",
                "something that was not there before",
                CODING,
                true,
                "a command that compares it with something other than your own expectation, and tries a case that the request does not give",
            ),
            Self::Debugging => row(
                "debugging",
                "the cause of a fault, and its repair",
                CODING,
                true,
                "the command that showed the fault, seen failing before the repair and passing after it",
            ),
            Self::Refactoring => row(
                "refactoring",
                "the same behaviour in a better shape",
                CODING,
                true,
                "the tests from before pass, and none of them was changed",
            ),
            Self::Testing => row(
                "testing",
                "tests, and what they find",
                CODING,
                true,
                "the test command, and each new test seen failing once",
            ),
            Self::Review => row(
                "review",
                "a judgement of what somebody made",
                (Role::Coding, Tier::T2),
                false,
                "each finding with its place and a quote; never by whoever made it",
            ),
            Self::Documentation => row(
                "documentation",
                "text that people read",
                (Role::Documentation, Tier::T4),
                true,
                "the commands and names in it exist, and it reads like a person wrote it",
            ),
            Self::Benchmarking => row(
                "benchmarking",
                "a number, to compare or decide",
                CODING,
                true,
                "the command that measures, with the commit, the machine and how often it ran",
            ),
            Self::Data => row(
                "data",
                "moving, changing or reading out data",
                CODING,
                true,
                "a count or a sum against the source, which stays until then",
            ),
            Self::Operations => row(
                "operations",
                "build, release, install, set up",
                CODING,
                true,
                "a command on the target that only reads",
            ),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.row().word
    }

    #[must_use]
    pub const fn role(self) -> Role {
        self.row().role
    }

    #[must_use]
    pub const fn starts_at(self) -> Tier {
        self.row().starts_at
    }

    #[must_use]
    pub const fn changes_files(self) -> bool {
        self.row().changes_files
    }

    /// Whether all of its work is in files of the project. A build, an installation or a measurement
    /// may change none of them.
    #[must_use]
    pub const fn needs_paths(self) -> bool {
        self.changes_files() && !matches!(self, Self::Benchmarking | Self::Operations)
    }

    /// Whether its check may simply be run again once files have changed: a measurement costs, and
    /// what was installed is changed by more than files.
    #[must_use]
    pub const fn is_run_again(self) -> bool {
        !matches!(self, Self::Benchmarking | Self::Operations)
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let word = text.trim();
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str().eq_ignore_ascii_case(word))
    }

    /// Every word, for a schema or an error.
    #[must_use]
    pub fn words() -> [&'static str; 13] {
        Self::ALL.map(Self::as_str)
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_written_as_it_is_read() {
        for kind in Kind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
            assert_eq!(Kind::parse(&kind.as_str().to_uppercase()), Some(kind));
        }
        assert_eq!(Kind::parse("work"), None);
    }

    #[test]
    fn what_only_looks_and_what_is_not_run_again() {
        let free = Kind::ALL
            .into_iter()
            .filter(|kind| kind.changes_files() && !kind.needs_paths());
        assert_eq!(
            free.collect::<Vec<_>>(),
            [Kind::Benchmarking, Kind::Operations]
        );
        let looks = Kind::ALL.into_iter().filter(|kind| !kind.changes_files());
        assert_eq!(
            looks.collect::<Vec<_>>(),
            [
                Kind::Research,
                Kind::Exploration,
                Kind::Planning,
                Kind::Review
            ]
        );
        let once = Kind::ALL.into_iter().filter(|kind| !kind.is_run_again());
        assert_eq!(
            once.collect::<Vec<_>>(),
            [Kind::Benchmarking, Kind::Operations]
        );
    }
}
