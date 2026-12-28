//! The word of cdeck's own rules on an act.

use std::path::Path;

use super::Laws;
use super::word::Word;
use crate::native::gate::act::{Act, Kind};
use crate::native::opinion::gates::{self, Held};
use crate::native::opinion::{Wants, fired, tally::PRODUCT};
use crate::native::tools::Cx;
use crate::native::tools::list::evidence::is_code;
use crate::native::tools::list::product::comes_first;

/// What a rule of cdeck's own holds, by what the session and the project show.
pub(super) fn by_opinion(act: &Act, laws: &Laws, cx: &Cx) -> Option<Word> {
    let root = &laws.places.root;
    if cx.past.is_off() {
        let never = cx.past.with(cx, |work| gates::never(work, root, act));
        return never.ok()?.map(|held| told(&held, act, cx));
    }
    let held = cx.past.judge(cx, |work| gates::gate(work, root, act))?;
    let Some(held) = held.or_else(|| before_product(act, root, cx)) else {
        let (place, line) = laws.signs.refuses(act, root)?;
        if let Err(error) = cx.journal.append(fired(place, Wants::Leave, &[], "")) {
            tracing::warn!(%error, "that a rule fired is not in the log");
        }
        return Some(Word::No(format!("{line} ({place})")));
    };
    Some(told(&held, act, cx))
}

/// Nothing of a program is changed before product has settled what is wanted. Prose may be: what is
/// settled can be written down in the project.
fn before_product(act: &Act, root: &Path, cx: &Cx) -> Option<Held> {
    let Kind::Write(path) = &act.kind else {
        return None;
    };
    let shown = crate::model::spelling::worded(path.strip_prefix(root).ok()?);
    let why = is_code(&shown).then(|| comes_first(cx))??;
    let why = format!(
        "{why}. This change is kept: `edit` with only `again: true` makes it, after that in the same reply"
    );
    Some(Held {
        rule: PRODUCT,
        why,
        may_ask: false,
    })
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
