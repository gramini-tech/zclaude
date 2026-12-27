//! The checks of a longer request, before its turn ends. Whoever does the work chose them too, and in
//! 26 of 88 failed runs that we read a passing test of the agent's own held the mistake. So it is
//! asked once which cases the request allows and nothing has tried.

use serde_json::json;

use super::points::{POINTS, request, was_told};
use super::{Loop, Mind};
use crate::model::kinds::Kind;
use crate::native::facts;
use crate::native::opinion::Work;
use crate::session::list::{How, Item, Owner, Stage, points};
use crate::session::log::LogError;

/// The key of the fact that asks for more cases.
const CASES: &str = "cases";
/// So many items are named.
const NAMED: usize = 8;

const ASKS: &str = "pass, and you chose them. The user goes on with cases of their own. Which does the request allow that no run has tried: another input than the one that is there, none of it, a lot of it, other names and paths, a second run? Run the ones that are likeliest to fail, together in one call, on a copy where they change something, and mend what fails. If they were all run already, name the runs.";

/// Whether a command of this session's own choice showed after event `since` that it is done.
fn is_shown_by_its_check(item: &Item, since: u64) -> bool {
    let is_run = matches!(&item.seen, Some((How::Run(_), _)));
    let is_made = item.add.kind.is_some_and(Kind::changes_files);
    item.owner == Owner::Here
        && item.stage == Stage::Verified
        && item.moved > since
        && is_run
        && is_made
}

impl Loop {
    /// Ask once a request for the cases that no check has tried; whether that was asked now.
    pub(super) async fn asks_for_cases(&self, mind: &mut Mind) -> Result<bool, LogError> {
        if !self.has_request() || !mind.once.insert(CASES) {
            return Ok(false);
        }
        let look = |work: &Work<'_>| {
            let (since, text) = request(work);
            let is_long = points(&text).len() >= POINTS;
            (is_long && !was_told(work, CASES, |_| true)).then_some(since)
        };
        let since = self.cx.blocking(move |cx| cx.past.judge(cx, look)).await;
        let Some(since) = since.flatten() else {
            return Ok(false);
        };
        let shown: Vec<String> = self.journal.list(|list| {
            let items = list.items().iter();
            let shown = items.filter(|item| is_shown_by_its_check(item, since));
            shown.take(NAMED).map(|item| item.id.0.clone()).collect()
        });
        if shown.is_empty() {
            return Ok(false);
        }
        let text = format!("The checks of {} {ASKS}", shown.join(", "));
        self.journal
            .append(facts::tell(CASES, json!(since), text, None))?;
        Ok(true)
    }
}
