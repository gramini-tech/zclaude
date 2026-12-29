//! Whether the answer of a child is all there is to look at.

use super::{Child, Item, List, Owner};
use crate::model::kinds::Kind;

impl List {
    /// It is where nothing is made: work of a kind that changes no file, or of one that need not,
    /// by a child that may change none.
    #[must_use]
    pub fn is_an_answer(&self, item: &Item) -> bool {
        let has_paths = |child: &Child| !child.paths.is_empty();
        let may_change = match &item.owner {
            Owner::Child(child) => self.children().get(child).is_some_and(has_paths),
            _ => false,
        } || !item.add.paths.is_empty();
        let need_not = |kind: Kind| !kind.changes_files() || (!may_change && !kind.needs_paths());
        item.add.kind.is_some_and(need_not)
    }
}
