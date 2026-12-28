//! How hard a model thinks, in the words that models and their programs take.

use serde::{Deserialize, Serialize};

/// The enum, the list of all, least first, and the word of each are made of one table.
macro_rules! efforts {
    ($($(#[$note:meta])* $effort:ident = $word:literal,)*) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
        )]
        pub enum Effort {
            $($(#[$note])* #[serde(rename = $word)] $effort,)*
        }

        impl Effort {
            pub const ALL: [Self; [$($word),*].len()] = [$(Self::$effort),*];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$effort => $word,)*
                }
            }
        }
    };
}

efforts! {
    Low = "low",
    /// What most models start at where nobody says.
    #[default]
    Medium = "medium",
    High = "high",
    Xhigh = "xhigh",
    Max = "max",
}

impl Effort {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let word = text.trim();
        Self::ALL
            .into_iter()
            .find(|effort| effort.as_str().eq_ignore_ascii_case(word))
    }

    /// One more. `max` is a person's to name: it costs much for little.
    #[must_use]
    pub fn more(self) -> Self {
        let mut up_to_most = Self::ALL.into_iter().filter(|one| *one < Self::Max);
        up_to_most.find(|one| *one > self).unwrap_or(self)
    }
}

impl std::fmt::Display for Effort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_effort_is_written_as_it_is_read_and_only_a_person_names_the_most() {
        for effort in Effort::ALL {
            assert_eq!(serde_json::to_value(effort).unwrap(), effort.as_str());
            assert_eq!(Effort::parse(effort.as_str()), Some(effort));
        }
        let more = Effort::ALL.map(Effort::more);
        assert_eq!(
            more.map(Effort::as_str),
            ["medium", "high", "xhigh", "xhigh", "max"]
        );
        assert_eq!(Effort::parse("ultra"), None);
    }
}
