//! Words that whoever leads this session wrote, found in its log.

use super::judged;
use crate::native::opinion::Work;
use crate::native::tools::Cx;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Event};
use crate::session::handoff::said_until;
use crate::session::ids::SessionId;
use crate::session::list::words;

/// Who wrote these words to this session, if whoever leads it did.
pub(super) fn speaker_of(cx: &Cx, quote: &str) -> Result<Option<Author>, String> {
    let parent = cx.journal.opened().parent.clone();
    judged(cx, |work| {
        let by = said_after(work, parent.as_ref(), quote, 0);
        // What was said before the work moved here has no line of its own any more.
        let moved = || {
            let said = said_until(&work.events, u64::MAX);
            let at = "before".to_owned();
            said.iter()
                .any(|text| has(text, quote))
                .then_some(Author::Owner { at })
        };
        Ok(by.or_else(moved))
    })
}

/// Who wrote these words after event `since`, if whoever leads this session did.
#[must_use]
pub fn said_after(
    work: &Work<'_>,
    parent: Option<&SessionId>,
    quote: &str,
    since: u64,
) -> Option<Author> {
    let later = work.events.iter().rev();
    let mut later = later.take_while(|event| event.seq > since);
    later.find_map(|event| {
        let (by, text) = written(event)?;
        (by.leads(parent) && has(&text, quote)).then(|| by.clone())
    })
}

/// What somebody wrote to this session, and who.
fn written(event: &Event) -> Option<(&Author, String)> {
    match &event.body {
        Body::Said { by, content, .. } => Some((by, say_all(content))),
        Body::Answered { by, value, .. } => Some((by, value.to_string())),
        _ => None,
    }
}

/// Whether `text` has the words of `quote` in a row.
fn has(text: &str, quote: &str) -> bool {
    let (text, quoted) = (words(text), words(quote));
    !quoted.is_empty() && text.windows(quoted.len()).any(|run| run == quoted)
}
