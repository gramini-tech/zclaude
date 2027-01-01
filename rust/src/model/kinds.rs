//! What a piece of work is for. Its kind says on whose account it is done, on which model it
//! starts, whether it changes files and what shows that it is done. An account keeps one of the
//! few roles that a person gives out; each kind belongs to one of them, and `roles.json` may say
//! otherwise for each.

use serde::{Deserialize, Serialize};

use super::effort::Effort;
use super::roles::Role;
use super::tiers::Tier;

/// What is known of a kind: one row of the table in `docs/tasks.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub word: &'static str,
    pub is_for: &'static str,
    pub role: Role,
    pub starts_at: Tier,
    /// How hard it is thought about where nobody says; without one, as the model does by itself.
    pub thinks: Option<Effort>,
    pub changes_files: bool,
    /// What shows that it is done; told when an item of the kind starts.
    pub shown_by: &'static str,
}

/// Whose account does it, on which model, and how hard that one thinks.
type By = (Role, Tier, Option<Effort>);

const fn row(
    word: &'static str,
    is_for: &'static str,
    (role, starts_at, thinks): By,
    changes_files: bool,
    shown_by: &'static str,
) -> Row {
    Row {
        word,
        is_for,
        role,
        starts_at,
        thinks,
        changes_files,
        shown_by,
    }
}

const CODING: By = (Role::Coding, Tier::T2, Some(Effort::Medium));
const READING: By = (Role::Researcher, Tier::T3, None);
/// What others build on, or rely on as the verdict.
const fn judging(role: Role) -> By {
    (role, Tier::T2, Some(Effort::High))
}

/// The kinds, each with its row: the enum, the list of all and what is known of one are made of this.
macro_rules! kinds {
    ($($kind:ident: $row:expr,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Kind {
            $($kind,)*
        }

        impl Kind {
            pub const ALL: [Self; [$(stringify!($kind)),*].len()] = [$(Self::$kind),*];

            #[must_use]
            pub const fn row(self) -> Row {
                match self {
                    $(Self::$kind => $row,)*
                }
            }
        }
    };
}

kinds! {
    Research: row(
        "research",
        "facts from outside: documentation, versions, issues, papers",
        READING,
        false,
        "each fact with its address and date; look it up rather than remember it",
    ),
    Exploration: row(
        "exploration",
        "how this project or machine is now",
        READING,
        false,
        "file and line, or the command that shows it",
    ),
    Product: row(
        "product",
        "what a new problem is about, before anything is built",
        judging(Role::Master),
        true,
        "outcome, scope, success, stories, journeys and approach in its `evidence`, each from the request or from what was looked up",
    ),
    Planning: row(
        "planning",
        "what to do, and in which order",
        judging(Role::Master),
        false,
        "its steps are items on the list, each with its kind, its check and what it needs",
    ),
    Design: row(
        "design",
        "how the product itself looks and is used",
        CODING,
        true,
        "a picture of it in the running app",
    ),
    Development: row(
        "development",
        "something that was not there before",
        CODING,
        true,
        "a command that compares it with something other than your own expectation, and tries a case that the request does not give",
    ),
    Debugging: row(
        "debugging",
        "the cause of a fault, and its repair",
        CODING,
        true,
        "the command that showed the fault, seen failing before the repair and passing after it",
    ),
    Refactoring: row(
        "refactoring",
        "the same behaviour in a better shape",
        CODING,
        true,
        "the tests from before pass, and none of them was changed",
    ),
    Testing: row(
        "testing",
        "tests, and what they find",
        CODING,
        true,
        "the test command, and each new test seen failing once",
    ),
    Review: row(
        "review",
        "a judgement of what somebody made",
        judging(Role::Coding),
        false,
        "each finding with its place and a quote; never by whoever made it",
    ),
    Documentation: row(
        "documentation",
        "how something works, for those who use or build it",
        (Role::Documentation, Tier::T4, None),
        true,
        "the commands and names in it exist, and it reads like a person wrote it",
    ),
    Marketing: row(
        "marketing",
        "whatever customers read or get, in any language: copy, messages, emails, and how those look",
        (Role::Documentation, Tier::T3, None),
        true,
        "each claim with what proves it, and the thing as its reader gets it, in each language, with no placeholder left open",
    ),
    Writing: row(
        "writing",
        "a text that is read for itself: an article, a story, a talk, a letter",
        (Role::Documentation, Tier::T2, None),
        true,
        "it says what was asked, in the voice that was agreed, and every passage the user commented on was looked at",
    ),
    Benchmarking: row(
        "benchmarking",
        "a number, to compare or decide",
        CODING,
        true,
        "the command that measures, with the commit, the machine and how often it ran",
    ),
    Analysis: row(
        "analysis",
        "what measurements mean: product metrics, usage, profiles, speed, latency, quality",
        judging(Role::Researcher),
        true,
        "the query or sum behind each figure, what it counts and from when, and the main one reached by a second way",
    ),
    Data: row(
        "data",
        "moving or changing data",
        CODING,
        true,
        "a count or a sum against the source, which stays until then",
    ),
    Operations: row(
        "operations",
        "build, release, install, set up",
        CODING,
        true,
        "a command on the target that only reads",
    ),
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.row().word
    }

    /// How such work is done well, for whoever begins with it.
    #[must_use]
    pub fn told(self) -> &'static str {
        const ALL: &str = include_str!("../../assets/prompt/kinds.md");
        let mut parts = ALL.split("\n## ").skip(1);
        let own = parts.find_map(|part| {
            part.split_once('\n')
                .filter(|(word, _)| *word == self.as_str())
        });
        own.map_or("", |(_, text)| text.trim())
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
    pub const fn thinks(self) -> Option<Effort> {
        self.row().thinks
    }

    #[must_use]
    pub const fn changes_files(self) -> bool {
        self.row().changes_files
    }

    /// Whether all of its work is in files of the project. A build, an installation or a measurement
    /// may change none of them, and what is found out, counted or drafted may be an answer.
    #[must_use]
    pub const fn needs_paths(self) -> bool {
        self.changes_files()
            && !matches!(
                self,
                Self::Product
                    | Self::Marketing
                    | Self::Writing
                    | Self::Benchmarking
                    | Self::Analysis
                    | Self::Data
                    | Self::Operations
            )
    }

    /// Whether product settles first what is wanted. What only finds something out may come before
    /// that: product may need it.
    #[must_use]
    pub const fn waits_for_product(self) -> bool {
        !matches!(
            self,
            Self::Product | Self::Research | Self::Exploration | Self::Analysis | Self::Review
        )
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
    pub fn words() -> [&'static str; Self::ALL.len()] {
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
    fn every_kind_has_a_short_text_of_its_own() {
        for kind in Kind::ALL {
            let words = kind.told().split_whitespace().count();
            assert!((20..=80).contains(&words), "{kind}: {words} words");
        }
    }

    #[test]
    fn what_only_looks_and_what_is_not_run_again() {
        let free = Kind::ALL
            .into_iter()
            .filter(|kind| kind.changes_files() && !kind.needs_paths());
        assert_eq!(
            free.collect::<Vec<_>>(),
            [
                Kind::Product,
                Kind::Marketing,
                Kind::Writing,
                Kind::Benchmarking,
                Kind::Analysis,
                Kind::Data,
                Kind::Operations
            ]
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
