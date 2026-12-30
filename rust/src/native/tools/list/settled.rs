//! That it is settled what is wanted: its frame shows it, and no call.

use super::done::{by_command, seen_by};
use crate::model::kinds::Kind;
use crate::native::tools::Cx;
use crate::session::event::Level;
use crate::session::ids::CallId;
use crate::session::journal::Proof;
use crate::session::list::{How, Item, ListChange, missing};

/// What is wanted is settled before the work is done, so there is nothing to close afterwards.
pub(super) const SETTLED: &str =
    ". It is closed: no `done`, `verify` or `set` for it. Now the work";

pub(super) fn is_product(item: &Item) -> bool {
    item.add.kind == Some(Kind::Product)
}

/// What was settled stays so where only its check has failed since: then that has to pass, and
/// nothing is to be written again.
pub(super) async fn settled(
    item: &Item,
    evidence: Option<String>,
    cx: &Cx,
) -> Result<Proof, String> {
    let is_by_check = matches!(item.seen, Some((How::Run(_), _)));
    let before = item.add.frame.clone().filter(|_| is_by_check);
    let check = item.add.check().and_then(How::command);
    let Some((before, command)) = before.zip(check) else {
        return Ok(by_frame(item, evidence, cx));
    };
    by_command(item, command, cx).await?;
    let anew = evidence.filter(|frame| missing(frame).is_empty());
    Ok(by_frame(item, anew.or(Some(before.into())), cx))
}

/// Who verifies what product settled: its words show it, so whoever leads the problem goes on with
/// them. Waiting for somebody else would hold up every change; where the person has to agree,
/// `ask` is there.
fn seen(item: &Item, cx: &Cx) -> Option<How> {
    let is_child = cx.journal.opened().parent.is_some();
    if is_child {
        seen_by(item, is_child)
    } else {
        Some(How::Look)
    }
}

/// What product settles is its own evidence; the list refuses it where a part is missing.
fn by_frame(item: &Item, frame: Option<String>, cx: &Cx) -> Proof {
    Proof {
        done: ListChange::Done {
            evidence: CallId("frame".to_owned()),
            level: Level::Observed,
            frame: frame.map(Into::into),
        },
        by: seen(item, cx),
        shown: "settled".to_owned(),
    }
}
