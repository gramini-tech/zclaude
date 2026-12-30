//! Product goes first: before something is built it is settled what is wanted, however small it is.
//! The list holds what is built until then; here is who puts that item there, and what is said.

use super::List;
use super::input::{Add, Claim, Input, New};
use crate::model::kinds::Kind;
use crate::native::gate::mode::Mode;
use crate::native::tools::{Cx, Tool as _};
use crate::session::event::{Author, Call};
use crate::session::ids::ItemId;
use crate::session::list::{Added, List as Items, Stage, missing};

/// What the item of product is called where the model gives it no name.
const SETTLE: &str = "Settle what is wanted";

/// The same for a strong model.
pub const RULE_LIGHT: &str = "Each new problem goes to product first: in the reply with your first change, `add` an item of kind product whose `evidence` has `Outcome:`, `Scope:`, `Success:`, `Stories:`, `Journeys:` and `Approach:`, a few words each. A question that changes nothing needs none.";

/// How it is done, told once a window.
pub const RULE: &str = "Each new problem goes to product first, however small. In the reply with your first step, `add` an item of kind product whose `evidence` has `Outcome:`, `Scope:` (what is in, what is out), `Success:` (how one sees from outside that it is solved), `Stories:` (who wants what, and why), `Journeys:` (each step they take, also where it goes wrong) and `Approach:`. A few words each are enough for one small story. All that is built waits for it. A question that changes nothing needs none.";

/// Whether this session settles that itself: a child is given it, and plan mode has its own way.
#[must_use]
pub fn is_due(cx: &Cx) -> bool {
    !cx.past.is_off()
        && !cx.gate.laws().skips_product
        && cx.journal.opened().parent.is_none()
        && cx.gate.mode() != Mode::Plan
        && cx.journal.list(|list| list.frame().is_none())
}

/// The item that settles the problem at hand, put on the list where nobody has.
pub(super) fn first(cx: &Cx) -> Result<ItemId, String> {
    let there = |list: &Items| list.product().map(|item| item.id.clone());
    if let Some(id) = cx.journal.list(there) {
        return Ok(id);
    }
    let added = Added::new(SETTLE).of(Kind::Product);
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
    let is_complete = |list: &Items| {
        list.get(&id)
            .is_some_and(|item| item.stage == Stage::Complete)
    };
    if cx.journal.list(is_complete) {
        return Some(format!(
            "product goes first, and {id} is complete and not verified: `verify` it in the `list` where a child did it; else the user is asked and answers"
        ));
    }
    Some(format!(
        "product goes first, and {id} is open: say it `done` in the `list`, with `Outcome:`, `Scope:`, `Success:`, `Stories:`, `Journeys:` and `Approach:` in its `evidence`, a few words each where it is small"
    ))
}

/// That nobody else begins either, where `waits` says that their work is of a kind that waits.
pub fn is_settled_for(waits: bool, cx: &Cx) -> Result<(), String> {
    let why = waits.then(|| comes_first(cx)).flatten();
    why.map_or(Ok(()), |why| {
        Err(format!(
            "Not begun: {why}, and this again after it in the same reply."
        ))
    })
}

/// Whether `call` settles what is wanted, all of it.
#[must_use]
pub fn is_settled_by(call: &Call) -> bool {
    let entries = ["add", "done"].iter().filter_map(|key| call.input.get(key));
    let entries =
        entries.flat_map(|all| all.as_array().map_or(std::slice::from_ref(all), |all| all));
    let mut frames = entries.filter_map(|one| one.get("evidence")?.as_str());
    call.name == List.name() && frames.any(|frame| missing(frame).is_empty())
}

/// What is wanted, where it came as the `evidence` of other work: product settles that, and the
/// work stays to be done.
pub(super) fn framed(mut input: Input, cx: &Cx) -> Input {
    let mut new: Vec<New> = input.add.into_iter().map(New::from).collect();
    let is_wanted = is_due(cx) && !new.iter().any(is_product);
    let others = new.iter_mut().filter(|new| !is_product(new));
    let mut frames = others.filter_map(|new| {
        new.evidence
            .take_if(|evidence| missing(evidence).is_empty())
    });
    let first = frames.next();
    frames.for_each(drop);
    let product = first.filter(|_| is_wanted).map(|frame| New {
        text: SETTLE.to_owned(),
        kind: Some(Kind::Product.as_str().to_owned()),
        evidence: Some(frame),
        ..New::default()
    });
    let all = product.into_iter().chain(new);
    input.add = all.map(|new| Add::Whole(Box::new(new))).collect();
    input
}

/// What is said of a product item, said of the one that is open already.
pub(super) fn of_open(mut input: Input, cx: &Cx) -> Input {
    let open = |list: &Items| {
        let item = list.product().filter(|item| item.is_open())?;
        Some(item.id.0.clone())
    };
    let Some(id) = cx.journal.list(open) else {
        return input;
    };
    let new = input.add.into_iter().map(New::from);
    let (product, others): (Vec<New>, Vec<New>) = new.partition(is_product);
    let is_it = |claim: &Claim| product.iter().any(|new| new.text == claim.item());
    let claims = input.done.into_iter();
    let claims = claims.map(|one| if is_it(&one) { one.of(&id) } else { one });
    input.done = claims.chain(shown(&product, &id)).collect();
    // One that nothing is said of gets the id of the other as its answer.
    let is_said = input.done.iter().any(|claim| claim.item() == id);
    let left = product.into_iter().filter(|_| !is_said);
    let all = others.into_iter().chain(left);
    input.add = all.map(|new| Add::Whole(Box::new(new))).collect();
    input
}

/// What the items `new` come with to show them, said of `id`.
fn shown(new: &[New], id: &str) -> Vec<Claim> {
    let all = new.iter().filter_map(|new| new.evidence.clone());
    let claim = |evidence| Claim::Shown {
        item: id.to_owned(),
        evidence: Some(evidence),
    };
    all.map(claim).collect()
}

fn is_product(new: &New) -> bool {
    new.kind.as_deref().and_then(Kind::parse) == Some(Kind::Product)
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
