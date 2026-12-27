//! A hold, where it is needed.

use crate::native::tools::Cx;
use crate::session::list::{Changed, Item};

/// What is to be changed without a hold that says what `needs` says already: that one ends by
/// itself, and a hold does not. And what there is to say of it.
pub(super) fn without_a_second_hold(
    item: &Item,
    changed: Changed,
    cx: &Cx,
) -> (Option<Changed>, String) {
    let is_held = changed.hold.as_ref().is_some_and(|it| !it.why.is_empty());
    let need = cx.journal.list(|list| list.waits_for(item).cloned());
    let Some(need) = need.filter(|_| is_held) else {
        return (Some(changed), String::new());
    };
    let changed = Changed {
        hold: None,
        ..changed
    };
    let id = &item.id;
    (
        Some(changed).filter(|changed| *changed != Changed::default()),
        format!(" ({id} begins by itself once {need} is verified: no hold is needed)"),
    )
}
