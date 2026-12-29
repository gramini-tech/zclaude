//! Which call about sessions a request is.

use http::Method;

use crate::session::ids::{PileId, SessionId};

/// Which call it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Harnesses,
    /// The folders that teams worked in, and where each comes from.
    Projects,
    Open,
    Show(SessionId),
    Order(SessionId),
    Move(SessionId),
    Remove(SessionId),
    Events(SessionId),
    Pile(SessionId, PileId),
    /// An image for the session, to be named in what is said next.
    Image(SessionId),
    /// What can be called up in it by name.
    Commands(SessionId),
    /// The files of its folder that a few letters may mean.
    Files(SessionId),
    Work(SessionId),
    Feed(SessionId),
    /// Its list, or one item of it.
    List(SessionId),
    /// Where work goes that it gives to a child.
    Places(SessionId),
    /// Its children at work.
    Alive(SessionId),
    /// What language servers know of its code.
    Code(SessionId),
    /// The person's login to an MCP server, and the token of the moment.
    Login(SessionId),
    /// A session starts a child.
    Child(SessionId),
    /// A session says something to a child of its own.
    Tell(SessionId, SessionId),
}

impl Asked {
    /// `None`: not a call about sessions.
    #[must_use]
    pub fn of(method: &Method, path: &str) -> Option<Self> {
        let path = path.strip_prefix("/__cdeck/api/")?;
        let parts: Vec<&str> = path.split('/').collect();
        Some(match (method.as_str(), parts.as_slice()) {
            ("GET", ["harnesses"]) => Self::Harnesses,
            ("GET", ["projects"]) => Self::Projects,
            ("POST", ["sessions"]) => Self::Open,
            ("GET", ["sessions", id]) => Self::Show((*id).into()),
            ("DELETE", ["sessions", id]) => Self::Remove((*id).into()),
            (method, ["sessions", id, what]) => return Self::of_one(method, (*id).into(), what),
            ("GET", ["sessions", id, "piles", pile]) => Self::Pile((*id).into(), (*pile).into()),
            ("POST", ["sessions", id, "children", child]) => {
                Self::Tell((*id).into(), (*child).into())
            }
            _ => return None,
        })
    }

    fn of_one(method: &str, id: SessionId, what: &str) -> Option<Self> {
        Some(match (method, what) {
            ("POST", "orders") => Self::Order(id),
            ("POST", "move") => Self::Move(id),
            ("GET", "events") => Self::Events(id),
            ("POST", "piles") => Self::Image(id),
            ("GET", "commands") => Self::Commands(id),
            ("GET", "files") => Self::Files(id),
            ("GET", "list") => Self::List(id),
            ("GET", "places") => Self::Places(id),
            ("GET", "children") => Self::Alive(id),
            ("POST", "work") => Self::Work(id),
            ("POST", "feed") => Self::Feed(id),
            ("POST", "mcp") => Self::Login(id),
            ("POST", "code") => Self::Code(id),
            ("POST", "children") => Self::Child(id),
            _ => return None,
        })
    }

    /// Whether it only looks something up on the disk.
    #[must_use]
    pub const fn only_looks(&self) -> bool {
        matches!(
            self,
            Self::Harnesses
                | Self::Projects
                | Self::Show(_)
                | Self::Commands(_)
                | Self::Files(_)
                | Self::List(_)
                | Self::Places(_)
                | Self::Alive(_)
        )
    }

    /// The session whose worker alone may call this.
    #[must_use]
    pub const fn worker_of(&self) -> Option<&SessionId> {
        match self {
            Self::Work(id)
            | Self::Feed(id)
            | Self::Login(id)
            | Self::Code(id)
            | Self::Child(id)
            | Self::Tell(id, _)
            | Self::Places(id)
            | Self::Alive(id) => Some(id),
            _ => None,
        }
    }
}
