//! What a child was told of an item counts once its own log has it, and that comes back here.

use std::time::Duration;

use super::{letter, over};
use crate::native::tools::Cx;
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{List, ListChange};

/// A child at work writes it within 50 ms, also between two words of its model.
const ECHO: Duration = Duration::from_secs(1);

/// Whether `item` has news after event `since`, now or in a moment.
async fn is_heard(cx: &Cx, item: &ItemId, since: u64) -> bool {
    let mut grew = cx.journal.follow();
    let has_news = |list: &List| list.get(item).is_some_and(|item| item.news > since);
    let heard = async {
        while !cx.journal.list(has_news) {
            if grew.changed().await.is_err() {
                return false;
            }
        }
        true
    };
    tokio::time::timeout(ECHO, heard).await.unwrap_or(false)
}

/// Wait until `change`, which was sent to `child`, has come back. The end of an item whose child
/// does not work any more is written here in its place: nobody else would. What is to be said of
/// it otherwise.
pub(super) async fn comes_back(
    cx: &Cx,
    child: &SessionId,
    item: &ItemId,
    change: ListChange,
    since: u64,
) -> Result<Option<String>, String> {
    if is_heard(cx, item, since).await {
        return Ok(None);
    }
    let is_at_work = cx.journal.children_at_work().contains(child);
    if is_at_work || !over(&change) {
        let name = letter(child, cx);
        return Ok(Some(format!(
            " ({name} has been told, and has not taken it up yet)"
        )));
    }
    let said = cx.journal.say_of(item, change, None);
    said.map(|()| None).map_err(|why| format!("{why}."))
}
