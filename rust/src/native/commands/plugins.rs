//! `/plugin`: what comes with skills, hooks and servers of its own, and what the person does about it.

use super::table::Things;
use super::{At, Line, Shown, mcp};
use crate::native::plugins::desk::{Desk, Wish};
use crate::session::block::Block;

impl Things {
    pub(super) async fn does(self, at: &At, line: &Line) -> Shown {
        match self {
            Self::Servers => mcp::does(at, line).await,
            Self::Plugins => does(at, line).await,
        }
    }
}

async fn does(at: &At, line: &Line) -> Shown {
    let words: Vec<&str> = line.rest.split_whitespace().collect();
    let wish = Wish::of(&words)?;
    let changes = wish.changes();
    if changes && at.cx.journal.opened().image.is_some() {
        let why = "A session in a container reads the plugins of its machine and changes none. Say it in another session, or as `cdeck setup plugin`.";
        return Err(why.to_owned());
    }
    let desk = Desk {
        at: at.places(),
        env: at.env.clone(),
        is_logged: true,
    };
    let said = desk.does(wish).await?;
    if changes {
        // Its hooks and servers are there from the next request on, as its skills are by themselves.
        mcp::reread(at).await?;
    }
    Ok(vec![Block::text(said)])
}
