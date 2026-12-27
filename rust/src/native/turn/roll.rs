//! The window of a turn: brought up to the log, opened, and rolled when the conversation is folded up.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::Ordering;

use serde_json::json;

use super::news::Unread;
use super::points::open_since;
use super::{Loop, Mind};
use crate::native::cancel::Cancel;
use crate::native::compact;
use crate::native::drive::Request;
use crate::native::gate::hooks;
use crate::native::opinion::signs;
use crate::native::window::Window;
use crate::native::{prompt, tools};
use crate::session::event::{Author, Body, Event, Fault, TurnEnd};
use crate::session::list::Item;
use crate::session::log::{LogError, Tail};
use crate::session::reading::{Reading as _, live};

/// The room that is kept free for a reply, before the window is rolled.
const RESERVE: u64 = 20_000;
/// What a summary may have.
const SUMMARY: u64 = 12_000;

impl Loop {
    /// Roll the window now, because the person said so.
    pub async fn compact(&mut self, cancel: &Cancel) -> Result<(), LogError> {
        self.catch_up().await?;
        if self.window.messages().len() > 1 {
            self.roll(cancel, "manual").await?;
        } else {
            self.journal.append(Body::Folding { off: true })?;
        }
        self.wished.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Bring the window up to the log.
    pub(super) async fn catch_up(&mut self) -> Result<(), LogError> {
        loop {
            while let Some(event) = self.tail.event()? {
                if matches!(event.body, Body::Rewound { .. }) {
                    self.again().await?;
                } else {
                    self.take(&event)?;
                }
            }
            if self.window.is_open() {
                return Ok(());
            }
            self.open(None, 0)?;
        }
    }

    fn take(&mut self, event: &Event) -> Result<(), LogError> {
        self.chosen.take(event);
        match &event.body {
            Body::Said { id, by, content } if by.leads(self.journal.opened().parent.as_ref()) => {
                let unread = Unread {
                    prompt: (id.clone(), content.clone()),
                    is_persons: matches!(by, Author::Owner { .. }),
                };
                self.unread.insert(event.seq, unread);
            }
            Body::Told { key, .. } => self
                .unread
                .retain(|_, unread| *key != prompt::key_of(&unread.prompt.0)),
            Body::Replied { upto, .. } => self.unread.retain(|seq, _| seq > upto),
            _ => {}
        }
        self.window.take(event)?;
        if matches!(event.body, Body::Replied { .. })
            && let Some(used) = self.served.as_ref().and_then(|s| s.used)
        {
            self.full = Some((used, self.window.weight()));
        }
        Ok(())
    }

    /// Read the log from its start: a rewind took something back.
    async fn again(&mut self) -> Result<(), LogError> {
        let events = self.journal.history().await?;
        self.window = Window::new(self.journal.piles().clone());
        self.unread.clear();
        for event in live(&events) {
            self.take(event)?;
        }
        self.full = None;
        let last = events.last().map_or(0, |e| e.seq);
        self.tail = Tail::of(self.journal.home(), &self.journal.opened().id, last)?;
        Ok(())
    }

    /// Freeze a prefix, and start a window with it.
    fn open(&self, carried: Option<String>, upto: u64) -> Result<(), LogError> {
        let piles = self.journal.piles();
        let session = &self.journal.opened().id;
        let left_out = if self.cx.past.is_off() {
            BTreeSet::new()
        } else {
            signs::left_out(&self.boot.taught, session.as_str(), upto)
        };
        self.journal.append(Body::Window {
            system: piles.keep(self.boot.system(&left_out).to_string().as_bytes())?,
            tools: piles.keep(tools::definitions().to_string().as_bytes())?,
            carried: match carried {
                Some(carried) => Some(piles.keep(carried.as_bytes())?),
                None => None,
            },
            upto,
        })?;
        for body in signs::untold(&left_out) {
            self.journal.append(body)?;
        }
        Ok(())
    }

    /// Fold the conversation up. `false`: it was stopped, and nothing has changed.
    pub(super) async fn roll(&mut self, cancel: &Cancel, by: &str) -> Result<bool, LogError> {
        self.journal.append(Body::Folding { off: false })?;
        let _ = self
            .moment(hooks::COMPACT, by, json!({ "trigger": by }))
            .await;
        let ControlFlow::Continue(summary) = self.summary(cancel).await? else {
            self.journal.append(Body::Folding { off: true })?;
            return Ok(false);
        };
        self.next_window(summary.as_deref()).await?;
        Ok(true)
    }

    /// The conversation in the model's words, if it finds any; a break when it was stopped.
    async fn summary(
        &mut self,
        cancel: &Cancel,
    ) -> Result<ControlFlow<(), Option<String>>, LogError> {
        let (wish, size) = (self.wish(), self.size());
        let on_disk = self.journal.settled().await?;
        let request = || Request {
            say: Some(compact::ASK),
            why: Some("summary"),
            ..Request::new(&wish, size, SUMMARY, on_disk)
        };
        let (drive, window) = (&mut self.drive, &mut self.window);
        Ok(compact::summary(drive, window, request, cancel).await)
    }

    /// Start a window with what the last one leaves it.
    async fn next_window(&mut self, summary: Option<&str>) -> Result<(), LogError> {
        if let Some(summary) = summary {
            let summary = summary.to_owned();
            self.journal.append(Body::Folded { summary })?;
        }
        let events = self.journal.history().await?;
        let carried = carried(&events, &mut self.window, summary);
        self.goes_on_in(carried).await?;
        self.begin("compact").await
    }

    /// Whoever takes over from here has the request, `item` with what its check says, and the
    /// files, in a window of its own.
    pub(super) async fn starts_afresh(
        &mut self,
        item: &Item,
        check: &str,
        printed: &str,
    ) -> Result<(), LogError> {
        self.catch_up().await?;
        let events = self.journal.history().await?;
        let carried = compact::afresh(&live(&events), item, check, printed);
        self.goes_on_in(carried).await
    }

    async fn goes_on_in(&mut self, carried: String) -> Result<(), LogError> {
        let upto = self.window.seq();
        // The next window starts from the files as they are now.
        self.reread().await;
        self.open(Some(carried), upto)?;
        self.full = None;
        self.catch_up().await
    }

    pub(super) async fn rolled(&mut self, cancel: &Cancel) -> Result<Option<TurnEnd>, LogError> {
        let done = self.roll(cancel, "auto").await?;
        Ok((!done).then_some(TurnEnd::Stopped))
    }

    /// Whether a request of `size` leaves too little of the window. A question that the model has
    /// still to answer comes first: its summary would be the answer to that.
    pub(super) fn is_full(&self, size: u64, room: Option<u64>) -> bool {
        room.is_some_and(|room| size + RESERVE.min(room / 5) > room)
            && open_since(self.window.told()).is_none()
    }

    /// The conversation did not fit: roll the window, and when that did not help, say so.
    pub(super) async fn too_long(
        &mut self,
        cancel: &Cancel,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        if std::mem::replace(&mut mind.has_rolled, true) {
            return Ok(Some(TurnEnd::Failed(
                Fault::new("The conversation does not fit the model, even folded up.").with_next(
                    "Start a new session for the rest, or choose a model with a larger window.",
                ),
            )));
        }
        self.rolled(cancel).await
    }
}

/// What the next window has of this one.
fn carried(events: &[Event], window: &mut Window, summary: Option<&str>) -> String {
    let mut counted = live(events);
    let upto = window.seq();
    counted.retain(|event| event.seq <= upto);
    compact::carried(&counted, window.messages(), summary)
}
