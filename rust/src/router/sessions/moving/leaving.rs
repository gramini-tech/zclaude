//! What a session leaves when its work goes on as another one, and how it stops for that.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::Move;
use crate::harness::seen;
use crate::harness::{self, Place};
use crate::model::api::ApiError;
use crate::router::sessions::{Given, Sessions};
use crate::session::block::Block;
use crate::session::container::{NONE, Room};
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::handoff;
use crate::session::ids::{ItemId, OrderId, SessionId};
use crate::session::log;
use crate::session::options::Chosen;
use crate::session::order::What;
use crate::session::reading::{Glance, live, read};

/// How long the old session may take to stop.
const STOPS: Duration = Duration::from_secs(20);
const LOOK: Duration = Duration::from_millis(50);
/// Said to the new one when the work was broken off.
const GO_ON: &str = "Go on with the work from where it was left.";

/// What of a session goes along besides its words, as it is before it stops.
pub struct Going {
    /// Its wakes, or the items that stand for them.
    kept: Vec<Body>,
    can_wake: bool,
    was_unfinished: bool,
}

impl Going {
    /// Whether it has to stop first.
    const fn is_at_work(&self) -> bool {
        self.was_unfinished || !self.kept.is_empty()
    }
}

/// What a session leaves to the one that goes on with its work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Leaving {
    pub old: Opened,
    /// The strength it was set to last.
    pub tier: Option<String>,
    pub(super) first: Vec<Body>,
    /// The new one begins without being told to.
    pub(super) goes_on: bool,
}

impl Leaving {
    /// Said to the old one when nobody else goes on with it: what it is to do itself after all.
    fn back(&self, why: &str) -> Option<String> {
        let dropped = self.first.iter().filter_map(|body| match body {
            Body::Later(later) => Some(format!("- {}", later.prompt)),
            _ => None,
        });
        let dropped: Vec<String> = dropped.collect();
        let again = match dropped.len() {
            0 => String::new(),
            _ => format!(" Set again what was to wake you:\n{}", dropped.join("\n")),
        };
        let is_needed = self.goes_on || !dropped.is_empty();
        is_needed.then(|| {
            format!("You were stopped to go on elsewhere, and that failed: {why} {GO_ON}{again}")
        })
    }
}

/// Who it was, as a machine sees it where the work lies in `cwd` and goes on in `room`.
#[must_use]
pub fn elsewhere(old: Opened, cwd: PathBuf, room: Option<&Room>) -> Opened {
    Opened {
        cwd,
        image: room.map(|room| room.image.clone()),
        // That names the folders of the machine it was on.
        path: None,
        ..old
    }
}

/// What to ask another machine for in place of this container.
fn asked_for(room: Option<&Room>) -> Option<String> {
    match room {
        None => Some(NONE.to_owned()),
        // It builds its own from what the project says.
        Some(room) if room.built => None,
        Some(room) => Some(room.image.clone()),
    }
}

impl Sessions {
    /// The same for one that goes to another machine, which says itself whether it can take it.
    /// With it, what container that machine is to be asked for.
    pub async fn goes_away(
        self: &Arc<Self>,
        from: &SessionId,
        to: &Move,
    ) -> Result<(Opened, Going, Option<String>), ApiError> {
        let (old, to) = (from.clone(), to.clone());
        self.beside(move |all| {
            let (opened, events) = all.whole(&old)?;
            if opened.parent.is_some() {
                return Err(ApiError::invalid(
                    "It works for another session here. Move that one.",
                ));
            }
            let going = going(&opened, &events, &to);
            let image = asked_for(Room::read(&all.home, &old).as_ref());
            Ok((opened, going, image))
        })
        .await
    }

    /// Stop it where it is at work. What it leaves has with it what it did until then.
    pub async fn left(
        self: &Arc<Self>,
        from: &SessionId,
        going: Going,
        at: &str,
    ) -> Result<Leaving, ApiError> {
        if going.is_at_work() {
            self.stop_and_wait(from, at).await?;
        }
        let from = from.clone();
        self.beside(move |all| {
            let (old, events) = all.whole(&from)?;
            Ok(leaving(old, &events, going))
        })
        .await
    }

    /// Nobody goes on with it elsewhere: it does so itself.
    pub async fn stays(self: &Arc<Self>, leaving: &Leaving, why: &str) {
        let Some(text) = leaving.back(why) else {
            return;
        };
        let says = Given {
            id: OrderId::fresh(),
            at: String::new(),
            what: What::Say {
                content: vec![Block::text(text)],
            },
        };
        self.leaves(&leaving.old.id, Author::Harness, says).await;
    }

    /// Who a session is, and all of its events with nothing pointing elsewhere.
    pub(super) fn whole(&self, id: &SessionId) -> Result<(Opened, Vec<Event>), ApiError> {
        let events = seen::read(&self.home, &self.env, id)?;
        Ok((self.opened(id)?, events))
    }

    /// Two at work on one folder would undo each other's work.
    async fn stop_and_wait(self: &Arc<Self>, id: &SessionId, at: &str) -> Result<(), ApiError> {
        let by = Author::Owner { at: at.to_owned() };
        let until = Instant::now() + STOPS;
        let mut is_told = false;
        while Instant::now() < until {
            let whole = id.clone();
            let read = move |all: &Arc<Self>| log::read(&all.home, &whole, 0);
            let glance = Glance::of(live(&self.beside(read).await?));
            if glance.is_closed() || (glance.unanswered().is_empty() && glance.laters().is_empty())
            {
                return Ok(());
            }
            if !is_told {
                let stop = Given {
                    id: OrderId::fresh(),
                    at: at.to_owned(),
                    what: What::Stop,
                };
                // What it says to that does not matter; that its turn ends does.
                let _ = self.order(id, by.clone(), stop).await?;
                is_told = true;
            }
            tokio::time::sleep(LOOK).await;
        }
        Err(ApiError::conflict(
            "The session is still at work and did not stop, so nothing was moved.",
        ))
    }
}

/// What of `old`, whose log holds `events`, goes along to where `to` says.
pub(super) fn going(old: &Opened, events: &[Event], to: &Move) -> Going {
    let name = to.harness.as_ref().unwrap_or(&old.harness);
    let can_wake = harness::find(name).is_some_and(|h| h.can(Place::Headless).wakes);
    let laters = Glance::of(live(events)).laters().clone().into_values();
    Going {
        kept: laters.map(|later| handoff::wake(later, can_wake)).collect(),
        can_wake,
        was_unfinished: handoff::is_unfinished(events),
    }
}

fn leaving(old: Opened, events: &[Event], going: Going) -> Leaving {
    let goes_on = going.was_unfinished || (going.can_wake && !going.kept.is_empty());
    let mut first = handoff::left_by(&old, events);
    first.extend(going.kept);
    first.extend(going.was_unfinished.then(|| Body::Said {
        id: ItemId::from(format!("go on from {}", old.id).as_str()),
        by: Author::Harness,
        content: vec![Block::text(GO_ON)],
    }));
    Leaving {
        tier: read::<Chosen>(events).tier,
        old,
        first,
        goes_on,
    }
}
