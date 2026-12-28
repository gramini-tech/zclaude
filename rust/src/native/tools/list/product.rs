//! Product goes first: before something is built it is settled what is wanted, however small it is.
//! The list holds what is built until then; here is who puts that item there, and what is said.

use super::input::{Add, New};
use crate::model::kinds::Kind;
use crate::native::gate::mode::Mode;
use crate::native::tools::Cx;
use crate::session::event::Author;
use crate::session::ids::ItemId;
use crate::session::list::{Added, List};

/// The same for a strong model.
pub const RULE_LIGHT: &str = "Each new problem goes to product first. In the reply with your first change, `add` an item of kind product and say it `done` with `evidence` that has `Outcome:`, `Scope:`, `Success:`, `Stories:`, `Journeys:` and `Approach:`, a few words each. A question that changes nothing needs none.";

/// How it is done, told once a window.
pub const RULE: &str = "Each new problem goes to product first, however small. In the reply with your first step, `add` an item of kind product and say it `done` with `evidence` that has `Outcome:`, `Scope:` (what is in, what is out), `Success:` (how one sees from outside that it is solved), `Stories:` (who wants what, and why), `Journeys:` (each step they take, also where it goes wrong) and `Approach:`. A few words each are enough for one small story. All that is built waits for it. A question that changes nothing needs none.";

/// Whether this session settles that itself: a child is given it, and plan mode has its own way.
#[must_use]
pub fn is_due(cx: &Cx) -> bool {
    !cx.past.is_off()
        && cx.gate.laws().is_product_first
        && cx.journal.opened().parent.is_none()
        && cx.gate.mode() != Mode::Plan
        && cx.journal.list(|list| list.frame().is_none())
}

/// The item that settles the problem at hand, put on the list where nobody has.
pub(super) fn first(cx: &Cx) -> Result<ItemId, String> {
    let there = |list: &List| list.product().map(|item| item.id.clone());
    if let Some(id) = cx.journal.list(there) {
        return Ok(id);
    }
    let added = Added::new("Settle what is wanted").of(Kind::Product);
    let put = cx.journal.put(added, Some(Author::Harness));
    put.map_err(|why| why.to_string())
}

/// Why nothing is built yet; `None` where it is settled what is wanted.
#[must_use]
pub fn comes_first(cx: &Cx) -> Option<String> {
    if !is_due(cx) {
        return None;
    }
    let id = first(cx).unwrap_or_else(ItemId);
    Some(format!(
        "product goes first, and {id} is open: say it `done` in the `list`, with `Outcome:`, `Scope:`, `Success:`, `Stories:`, `Journeys:` and `Approach:` in its `evidence`, a few words each where it is small, and this again after it in the same reply"
    ))
}

/// That nobody else begins either, where `waits` says that their work is of a kind that waits.
pub fn is_settled_for(waits: bool, cx: &Cx) -> Result<(), String> {
    let why = waits.then(|| comes_first(cx)).flatten();
    why.map_or(Ok(()), |why| Err(format!("Not begun: {why}.")))
}

/// Whether an item, as the model says it, is of a kind that product goes before.
fn is_built(new: &New) -> bool {
    let is_question = new.check.as_deref().map(str::trim) == Some("answer");
    let kind = new.kind.as_deref().and_then(Kind::parse);
    kind.is_some_and(Kind::waits_for_product) && !is_question && !new.text.trim().ends_with('?')
}

/// Product before what needs it, and there where that is due and nobody has named it.
pub(super) fn in_order(new: Vec<Add>, cx: &Cx) -> Vec<New> {
    let mut new: Vec<New> = new.into_iter().map(New::from).collect();
    let is_product = |new: &New| new.kind.as_deref().and_then(Kind::parse) == Some(Kind::Product);
    new.sort_by_key(|new| !is_product(new));
    let is_missing = !new.iter().any(is_product) && new.iter().any(is_built);
    if is_missing && is_due(cx) {
        // Where it cannot be put there, the first change says so.
        let _ = first(cx);
    }
    new
}

/// What product has settled, for whoever works on a part of it elsewhere.
#[must_use]
pub fn with_frame(mut added: Added, cx: &Cx) -> Added {
    let settled = || cx.journal.list(|list| list.frame().map(Into::into));
    added.frame = added.frame.or_else(settled);
    added
}
