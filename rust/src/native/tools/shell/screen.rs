//! Commands with a screen: what is typed to them, and what the screen shows once it has come to rest.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Cx, Done, Job, follow, stands_now, whole_seconds};
use crate::native::screen::typed;
use crate::session::block::Block;

/// How much of what was drawn is looked at: a program that draws much draws its whole screen often.
const DRAWN: u64 = 1024 * 1024;
/// How often a screen is looked at, and how many times it has to be the same to be at rest.
const LOOK: Duration = Duration::from_millis(100);
const STILL: u32 = 4;
/// How long one that keeps moving is waited for, where nobody says.
pub(super) const REST: f64 = 5.0;

/// All that a command has drawn, as far as it matters.
pub(super) fn drawn(job: &Job, cx: &Cx) -> Vec<u8> {
    let len = cx.piles.len(&job.pile).unwrap_or(0);
    let from = len.saturating_sub(DRAWN);
    let max = usize::try_from(len - from).unwrap_or(usize::MAX);
    cx.piles.read(&job.pile, from, max).unwrap_or_default()
}

/// The screen as it stands now.
pub(super) fn shown(job: &Job, cx: &Cx) -> Option<Block> {
    let text = crate::native::screen::shown(&drawn(job, cx));
    let text = crate::model::logger::redact_shown(&text);
    (!text.is_empty()).then_some(Block::Code {
        text,
        lang: None,
        at: None,
    })
}

/// Type these keys, and show what came of it. With `wait` something has to come within so many seconds.
pub(super) async fn keyed(job: &Arc<Job>, keys: &str, wait: Option<f64>, cx: &Cx) -> Done {
    if !job.has_screen() {
        return Done::failed(format!(
            "#{} was not started with `screen`, so it takes no keys.",
            job.pile
        ));
    }
    let (keys, own) = (keys.to_owned(), Arc::clone(job));
    let (sent, before) = cx
        .blocking(move |cx| {
            let drawn = drawn(&own, cx);
            (typed(&keys, &drawn), cx.piles.len(&own.pile).unwrap_or(0))
        })
        .await;
    if !job.hears(sent) {
        return Done::failed(format!("#{} has ended.", job.pile));
    }
    at_rest(job, before, wait, cx).await
}

/// How the screen stands once nothing has moved on it for a moment.
pub(super) async fn at_rest(job: &Arc<Job>, before: u64, wait: Option<f64>, cx: &Cx) -> Done {
    let limit = Duration::from_secs(whole_seconds(wait.unwrap_or(REST)));
    let began = Instant::now();
    let (mut last, mut still) = (before, 0);
    let is_awaited = |last: u64| wait.is_some() && last == before;
    while job.end().is_none()
        && !cx.cancel.is_cancelled()
        && began.elapsed() < limit
        && (still < STILL || is_awaited(last))
    {
        tokio::time::sleep(LOOK).await;
        let own = Arc::clone(job);
        let now = cx.blocking(move |cx| cx.piles.len(&own.pile).unwrap_or(0));
        let now = now.await;
        still = if now == last { still + 1 } else { 0 };
        last = now;
    }
    if cx.cancel.is_cancelled() {
        return follow(job, limit, cx).await;
    }
    let job = Arc::clone(job);
    cx.blocking(move |cx| stands_now(&job, cx)).await
}
