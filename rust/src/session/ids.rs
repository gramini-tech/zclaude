//! Names of things, each a type of its own so that two cannot be swapped.

use serde::{Deserialize, Serialize};

/// 16 random bytes as 32 hex characters.
fn random() -> String {
    let mut bytes = [0u8; 16];
    // The system's randomness failing leaves zeros, which the log's own checks then refuse as taken.
    let _ = getrandom::fill(&mut bytes);
    crate::model::paths::hex(&bytes)
}

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn fresh() -> Self {
                Self(random())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                Self(text.to_owned())
            }
        }
    };
}

id!(
    /// A session, chosen by whoever opens it: opening the same id twice is one session.
    SessionId
);
id!(
    /// A thing said, replied, listed or noted. Chosen by the sender, so a repeat has no effect.
    ItemId
);
id!(OrderId);
id!(AskId);
id!(
    /// A tool call, as the model named it.
    CallId
);
id!(
    /// A model request, as the router's ledger names it: what a reply cost is read there.
    RequestId
);
id!(
    /// A pile: its number while something still writes it, a hash when its content was known whole.
    PileId
);

id!(
    /// A post of the inbox: that of the order or event it stands for, so that posting it twice is
    /// one post.
    PostId
);
id!(
    /// A conversation of the inbox: that of the session it began with, or a group's own.
    RoomId
);

const ANSWER: &str = "answer-";

impl ItemId {
    /// The name under which a session passes on what `child` asks. Its answers have others.
    #[must_use]
    pub fn of_question(child: &SessionId, ask: &AskId) -> Self {
        Self(format!("{child}?{ask}"))
    }

    /// The name under which the answer to `ask` is said to a session that did not wait for it.
    #[must_use]
    pub fn of_answer(ask: &AskId) -> Self {
        Self(format!("{ANSWER}{ask}"))
    }

    #[must_use]
    pub fn is_answer(&self) -> bool {
        self.0.starts_with(ANSWER)
    }

    /// Of an item on another session's list: how that one is called here, and the item there.
    #[must_use]
    pub fn parts(&self) -> Option<(&str, &str)> {
        self.0.split_once('/')
    }

    /// This item, on the list of the session that is called `name`.
    #[must_use]
    pub fn of_other(&self, name: &str) -> Self {
        Self(format!("{name}/{self}"))
    }

    /// The number of an item on a session's own list.
    #[must_use]
    pub fn number(&self) -> Option<u64> {
        self.0.strip_prefix('i')?.parse().ok()
    }

    /// What `child` asks, if that is what this item passes on.
    #[must_use]
    pub fn question_of(&self, child: &SessionId) -> Option<AskId> {
        let rest = self.0.strip_prefix(child.as_str())?;
        rest.strip_prefix('?').map(AskId::from)
    }
}

impl SessionId {
    /// Whether this can name a directory: what a stranger sends becomes part of a path.
    #[must_use]
    pub fn is_safe(&self) -> bool {
        is_safe(&self.0)
    }
}

impl PileId {
    /// The first half of the hash of what is in it, where it is named after that: one that a
    /// command writes into has a number.
    #[must_use]
    pub fn sum(&self) -> Option<&str> {
        let sum = self.0.strip_prefix('h')?;
        let is_sum = sum.len() == 32 && sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        is_sum.then_some(sum)
    }

    #[must_use]
    pub fn is_safe(&self) -> bool {
        is_safe(&self.0)
    }
}

fn is_safe(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
