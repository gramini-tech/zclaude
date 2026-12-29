//! Whether a child may begin as it is asked for.

use super::Child;
use crate::model::kinds::Kind;
use crate::native::gate::act::real;
use crate::native::team::MOST;
use crate::native::tools::list::product::is_settled_for;
use crate::native::tools::list::prose::check_in;
use crate::native::tools::list::{effort_of, item_of, named};
use crate::native::tools::{Cx, resolve};
use crate::native::wake::now_ms;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Added, List, Rank};

/// What is so urgent that everything else waits.
fn emergency(cx: &Cx) -> Option<ItemId> {
    let urgent = |list: &List| Some(list.at(now_ms()).emergency()?.id.clone());
    cx.journal.list(urgent)
}

/// Whether something else is so urgent that nothing is started, or product is still to settle what is
/// wanted.
fn may_begin(next: Option<&Added>, kind: Kind, cx: &Cx) -> Result<(), String> {
    let is_urgent = next.is_some_and(|next| next.rank == Rank::URGENT);
    match emergency(cx).filter(|_| !is_urgent) {
        Some(urgent) => Err(format!(
            "{urgent} is urgent: nothing else is started until it is done."
        )),
        None => is_settled_for(kind.waits_for_product(), cx),
    }
}

impl Child {
    /// Whether it could begin as it is asked for, before anybody has a say in it.
    pub fn fits(&self, cx: &Cx) -> Result<(), String> {
        let next = self.item.as_deref().map(|name| item_of(cx, name));
        let next = next.transpose()?.map(|item| item.add);
        self.kind_to_begin(next.as_ref(), cx)?;
        self.tier()?;
        effort_of(self.effort.as_deref())?;
        check_in(self.check.as_deref())?;
        self.first_words(&SessionId::fresh(), cx).map(|_| ())
    }

    /// What its work is for, where it may begin.
    pub(super) fn kind_to_begin(&self, next: Option<&Added>, cx: &Cx) -> Result<Kind, String> {
        self.may_start(cx)?;
        let kind = self.kind_with(next)?;
        may_begin(next, kind, cx)?;
        Ok(kind)
    }

    /// What its work is for, as it is named or as the item that it takes over is.
    fn kind_with(&self, next: Option<&Added>) -> Result<Kind, String> {
        let kind = match self.kind.as_deref() {
            Some(word) => named(word)?,
            None => next.and_then(|next| next.kind).unwrap_or(Kind::Development),
        };
        if kind.needs_paths() && self.paths.is_empty() {
            return Err(format!(
                "A child for {kind} changes files: name the `paths` that it may change."
            ));
        }
        Ok(kind)
    }

    /// What is in the way of a child that this session starts as it is asked for.
    fn may_start(&self, cx: &Cx) -> Result<(), String> {
        if cx.journal.opened().parent.is_some() {
            return Err("A child starts no children: do the work yourself.".to_owned());
        }
        let given = [
            ("outcome", &self.outcome),
            ("evidence", &self.evidence),
            ("brief", &self.brief),
        ];
        if let Some((name, _)) = given.iter().find(|(_, text)| text.trim().is_empty()) {
            return Err(format!("`{name}` is empty."));
        }
        let at_work = cx.journal.children_at_work().len();
        if at_work >= MOST {
            return Err(format!(
                "{at_work} children are at work, which is the most there may be. Do something yourself, or end your turn: you go on when they have answered."
            ));
        }
        let is_outside = |path: &&String| {
            let at = real(&resolve(&cx.cwd, path));
            !cx.gate.laws().fence.may_write(&at)
        };
        if let Some(path) = self.paths.iter().find(is_outside) {
            return Err(format!(
                "{path} is outside the project, so no child changes it."
            ));
        }
        Ok(())
    }
}
