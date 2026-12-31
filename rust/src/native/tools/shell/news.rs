//! What the model hears of a command that it does not wait for: its end, and each line of one that
//! it follows.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::shown::{excerpt, stretch};
use super::{End, Job, Jobs, locked};
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// A command that ended while nobody waited for it, or one that is followed and has printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub pile: PileId,
    /// How, in a sentence.
    pub how: String,
    /// The start and end of its output, or what of it is new to who follows it.
    pub output: String,
}

/// So much of the output of a command that runs is shown beside it, in bytes.
const LAST: u64 = 2 * 1024;

/// What there is to be told of a command.
fn news_of(job: &Job, piles: &Piles) -> Option<News> {
    let line = job.command.lines().next().unwrap_or_default();
    let command: String = line.chars().take(120).collect();
    // Before what it has printed is read, so that nothing falls between the two.
    let end = job.end();
    let unheard = job.unheard(piles);
    let news = |how: String, output: String| News {
        pile: job.pile.clone(),
        how,
        output,
    };
    let part = |part: Range<u64>| stretch(piles, &job.pile, part);
    let Some(end) = end else {
        let said = format!("The command #{} (`{command}`) has printed:", job.pile);
        return Some(news(said, part(unheard?)));
    };
    if job.told.swap(true, Ordering::SeqCst) {
        return None;
    }
    let how = match end {
        End::Exit(code) => format!("exit code {code}"),
        End::Lost(why) => why.trim_end_matches('.').to_owned(),
    };
    let long = job.long().map(|long| format!(" {long}"));
    let ended = format!(
        "The background command #{} (`{command}`) has ended: {how}.{}",
        job.pile,
        long.unwrap_or_default()
    );
    let output = match (&job.heard, unheard) {
        (Some(_), rest) => rest.map(part).unwrap_or_default(),
        (None, _) => excerpt(piles, &job.pile, piles.len(&job.pile).unwrap_or(0)),
    };
    Some(news(ended, output))
}

impl Jobs {
    /// The commands whose end the model has not heard of, or a line of one that it follows; it has
    /// from here on.
    pub fn news(&self, piles: &Piles) -> Vec<News> {
        let jobs: Vec<Arc<Job>> = locked(&self.all).values().cloned().collect();
        let alone = jobs.iter().filter(|job| !job.is_waited_for());
        alone.filter_map(|job| news_of(job, piles)).collect()
    }

    /// Each command that runs now, since when, and the last that it has printed.
    #[must_use]
    pub fn at_work(&self, piles: &Piles) -> Vec<String> {
        let at_work = |job: &Arc<Job>| {
            let ran = job.began.elapsed().as_secs();
            let len = piles.len(&job.pile).unwrap_or_default();
            let last = stretch(piles, &job.pile, len.saturating_sub(LAST)..len);
            let printed = match last.trim() {
                "" => "It has printed nothing.".to_owned(),
                last => format!("The last that it has printed:\n{last}"),
            };
            format!("`{}`, for {ran} s so far. {printed}", job.command)
        };
        self.running().iter().map(at_work).collect()
    }
}
