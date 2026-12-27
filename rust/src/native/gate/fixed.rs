//! The word of cdeck's own rules on an act.

use super::Laws;
use super::word::Word;
use crate::native::gate::act::Act;
use crate::native::opinion::gates::{self, Held};
use crate::native::opinion::{Wants, fired};
use crate::native::tools::Cx;

/// What a rule of cdeck's own holds, by what the session and the project show.
pub(super) fn by_opinion(act: &Act, laws: &Laws, cx: &Cx) -> Option<Word> {
    let root = &laws.places.root;
    if cx.past.is_off() {
        let never = cx.past.with(cx, |work| gates::never(work, root, act));
        return never.ok()?.map(|held| told(&held, act, cx));
    }
    let Some(held) = cx.past.judge(cx, |work| gates::gate(work, root, act))? else {
        let (place, line) = laws.signs.refuses(act, root)?;
        if let Err(error) = cx.journal.append(fired(place, Wants::Leave, &[], "")) {
            tracing::warn!(%error, "that a rule fired is not in the log");
        }
        return Some(Word::No(format!("{line} ({place})")));
    };
    Some(told(&held, act, cx))
}

/// The word on an act that a rule holds, which is also in the log.
fn told(held: &Held, act: &Act, cx: &Cx) -> Word {
    if let Err(error) = cx.journal.append(held.body(act, &cx.cwd)) {
        tracing::warn!(%error, "that a rule fired is not in the log");
    }
    let why = format!("{} ({})", held.why, held.rule);
    if held.may_ask {
        Word::Person { why }
    } else {
        Word::No(why)
    }
}
