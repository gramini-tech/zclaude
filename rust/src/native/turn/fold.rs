//! The conversation is folded up: what is asked for, what it becomes, and what the hooks say to it.

use std::ops::ControlFlow;

use serde_json::json;

use super::Loop;
use crate::native::cancel::Cancel;
use crate::native::compact::{self, Summary};
use crate::native::drive::Request;
use crate::native::gate::hooks;
use crate::native::window::Window;
use crate::native::wished::Wish;
use crate::session::event::{Body, Event};
use crate::session::log::LogError;
use crate::session::reading::live;

/// What a summary may have.
const SUMMARY: u64 = 12_000;

/// What came of folding.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Folded {
    Done,
    /// A hook keeps the conversation as it is.
    Held,
    Stopped,
}

impl Loop {
    /// Fold the conversation up, because of a `wish`, or because it is full. `false`: it was stopped,
    /// and nothing has changed. A hook may keep it as it is.
    pub(super) async fn roll(
        &mut self,
        cancel: &Cancel,
        wish: Option<&Wish>,
    ) -> Result<bool, LogError> {
        let by = if wish.is_some() { "manual" } else { "auto" };
        self.journal.append(Body::Folding { off: false })?;
        let keep = wish.map_or("", |wish| &wish.keep);
        let folded = match self.before_folding(by, keep).await {
            Some(asked) => self.folds(&asked, cancel, wish).await?,
            None => Folded::Held,
        };
        if folded != Folded::Done {
            self.journal.append(Body::Folding { off: true })?;
        }
        if wish.is_some() {
            // Only now: until then the session is at work.
            self.wished.is_done();
        }
        Ok(folded != Folded::Stopped)
    }

    /// What is asked for as the summary, unless a hook does not have the conversation folded.
    async fn before_folding(&self, by: &str, keep: &str) -> Option<String> {
        let about = json!({ "trigger": by, "custom_instructions": keep });
        let heard = self.moment(hooks::COMPACT, by, about).await;
        let is_held = heard.denies();
        tracing::debug!(
            is_held,
            why = heard.reason,
            "the conversation is to be folded"
        );
        let mut besides = heard.context;
        besides.extend(Some(keep.to_owned()).filter(|keep| !keep.is_empty()));
        (!is_held).then(|| compact::asked(&besides))
    }

    async fn folds(
        &mut self,
        asked: &str,
        cancel: &Cancel,
        wish: Option<&Wish>,
    ) -> Result<Folded, LogError> {
        let summary = match wish {
            Some(wish) if wish.is_leads => Summary::Leads(wish.keep.trim().to_owned()),
            _ => match self.summary(asked, cancel).await? {
                ControlFlow::Continue(own) => own.map_or(Summary::None, Summary::Own),
                ControlFlow::Break(()) => return Ok(Folded::Stopped),
            },
        };
        self.next_window(&summary).await?;
        let by = if wish.is_some() { "manual" } else { "auto" };
        let about = || json!({ "trigger": by, "compact_summary": summary.text() });
        self.cx
            .gate
            .told(hooks::COMPACTED, by, about, &self.cx)
            .await;
        Ok(Folded::Done)
    }

    /// The conversation in the model's words, if it finds any; a break when it was stopped.
    async fn summary(
        &mut self,
        asked: &str,
        cancel: &Cancel,
    ) -> Result<ControlFlow<(), Option<String>>, LogError> {
        let (wish, size) = (self.wish(), self.size());
        let on_disk = self.journal.settled().await?;
        let request = || Request {
            say: Some(asked),
            why: Some("summary"),
            ..Request::new(&wish, size, SUMMARY, on_disk)
        };
        let (drive, window) = (&mut self.drive, &mut self.window);
        Ok(compact::summary(drive, window, request, cancel).await)
    }

    /// Start a window with what the last one leaves it.
    async fn next_window(&mut self, summary: &Summary) -> Result<(), LogError> {
        if let Some(summary) = summary.text() {
            let summary = summary.to_owned();
            self.journal.append(Body::Folded { summary })?;
        }
        let events = self.journal.history().await?;
        let carried = carried(&events, &mut self.window, summary);
        self.goes_on_in(carried).await?;
        self.begin("compact").await
    }
}

/// What the next window has of this one.
fn carried(events: &[Event], window: &mut Window, summary: &Summary) -> String {
    let mut counted = live(events);
    let upto = window.seq();
    counted.retain(|event| event.seq <= upto);
    compact::carried(&counted, window.messages(), summary)
}
