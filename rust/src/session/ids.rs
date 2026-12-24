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
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

impl SessionId {
    /// Whether this can name a directory: what a stranger sends becomes part of a path.
    #[must_use]
    pub fn is_safe(&self) -> bool {
        is_safe(&self.0)
    }
}

impl PileId {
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
