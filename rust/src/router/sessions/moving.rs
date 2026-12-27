//! A team's work goes on in a new session, on another harness or account: because the one it has
//! is full, or down, or will not do it. The old session stays as it was.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::{Given, Sessions};
use crate::harness::seen::Seen;
use crate::harness::{self, Place};
use crate::model::api::{ApiError, Reply};
use crate::session::block::Block;
use crate::session::container::Room;
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::handoff;
use crate::session::ids::{ItemId, OrderId, SessionId};
use crate::session::log::{self, Writer};
use crate::session::options::{self, Chosen};
use crate::session::order::What;
use crate::session::reading::{Glance, live, read};

/// How long the old session may take to stop.
const STOPS: Duration = Duration::from_secs(20);
const LOOK: Duration = Duration::from_millis(50);
/// Said to the new one when the work was broken off.
const GO_ON: &str = "Go on with the work from where it was left.";

/// What a surface sends to move a session.
#[derive(Debug, Deserialize)]
pub struct Move {
    /// The new session, chosen by the sender: the same twice is one move.
    pub id: SessionId,
    #[serde(default)]
    pub at: String,
    pub harness: Option<String>,
    pub profile: Option<String>,
    pub tier: Option<String>,
}

/// What a new session starts with.
struct Going {
    opened: Opened,
    /// The wakes of the old one, or the items that stand for them.
    kept: Vec<Body>,
    can_wake: bool,
    was_unfinished: bool,
}

impl Sessions {
    pub async fn go_elsewhere(self: &Arc<Self>, from: &SessionId, to: Move) -> Reply {
        let (id, at, old) = (to.id.clone(), to.at.clone(), from.clone());
        let going = self.beside(move |all| all.going(&old, &to)).await?;
        if going.was_unfinished || !going.kept.is_empty() {
            self.stop_and_wait(from, &at).await?;
        }
        let goes_on = going.was_unfinished || (going.can_wake && !going.kept.is_empty());
        let (from, new) = (from.clone(), id.clone());
        let arriving = move |all: &Arc<Self>| {
            // With what it did while it was being stopped.
            let (from, events) = all.whole(&from)?;
            all.begin(going, &from, &events)?;
            all.show(&new)
        };
        let shown = self.beside(arriving).await?;
        (self.changed)(json!({ "kind": "session", "id": id }));
        if goes_on {
            self.want_worker(&id, &self.line(&id)).await;
        }
        Ok(shown)
    }

    /// What would go to the new session as the old one is now.
    fn going(&self, from: &SessionId, to: &Move) -> Result<Going, ApiError> {
        let (old, events) = self.whole(from)?;
        let opened = self.opened_for(&old, read::<Chosen>(&events), to)?;
        let can_wake = harness::find(&opened.harness).is_some_and(|h| h.can(Place::Headless).wakes);
        let laters = Glance::of(live(&events)).laters().clone();
        Ok(Going {
            opened,
            kept: laters
                .into_values()
                .map(|later| handoff::wake(later, can_wake))
                .collect(),
            can_wake,
            was_unfinished: handoff::is_unfinished(&events),
        })
    }

    /// Who a session is, and all of its events with nothing pointing elsewhere.
    fn whole(&self, id: &SessionId) -> Result<(Opened, Vec<Event>), ApiError> {
        let events = log::read(&self.home, id, 0)?;
        let (opened, _) = log::ends(&log::dir_of(&self.home, id)?, 0)?;
        let mut seen = Seen::of(opened.clone(), self.home.clone(), self.env.clone());
        let events = events.into_iter().map(|event| seen.event(event)).collect();
        Ok((opened, events))
    }

    /// What opens the new session. Refused before anything is stopped when it could not work.
    fn opened_for(&self, old: &Opened, had: Chosen, to: &Move) -> Result<Opened, ApiError> {
        options::check_tier(to.tier.as_deref()).map_err(ApiError::invalid)?;
        if to.id == old.id {
            return Err(ApiError::invalid("A session cannot move to itself."));
        }
        let name = to.harness.as_ref().unwrap_or(&old.harness);
        let known = harness::find(name)
            .ok_or_else(|| ApiError::invalid(format!("There is no harness {name:?}.")))?;
        // In a container, only the container knows what is in it.
        if old.image.is_none() {
            known
                .ready(Place::Headless, &self.env)
                .map_err(|fault| ApiError::invalid(fault.what).with_hint(fault.next))?;
        }
        self.check_account(known.id(), to.profile.as_deref(), &old.cwd)?;
        // The account it had goes along where the new harness can work on it.
        let kept = || {
            let had = old.profile.clone();
            had.filter(|name| self.check_account(known.id(), Some(name), &old.cwd).is_ok())
        };
        let profile = to.profile.clone().or_else(kept);
        Ok(Opened {
            root: if old.root == old.id {
                to.id.clone()
            } else {
                old.root.clone()
            },
            parent: old.parent.clone(),
            moved_from: Some(old.id.clone()),
            profile,
            tier: to.tier.clone().or(had.tier),
            ..old.again(to.id.clone(), known.id())
        })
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

    /// Write the new session's first events. One that was begun before gets those it lacks.
    fn begin(&self, going: Going, from: &Opened, events: &[Event]) -> Result<(), ApiError> {
        let opened = going.opened;
        let id = opened.id.clone();
        let moved_from = opened.moved_from.clone();
        let mut writer = match Writer::open(&self.home, opened) {
            Ok(writer) => writer,
            // It is at work already.
            Err(log::LogError::Held { .. }) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let there = writer.read()?;
        let first = there.first().map(|event| &event.body);
        if !matches!(first, Some(Body::Opened(first)) if first.moved_from == moved_from) {
            return Err(ApiError::conflict(format!("{id} is another session.")));
        }
        let mut first = handoff::left_by(from, events);
        first.extend(going.kept);
        if going.was_unfinished {
            first.push(Body::Said {
                id: ItemId::from(format!("go on from {}", from.id).as_str()),
                by: Author::Harness,
                content: vec![Block::text(GO_ON)],
            });
        }
        if let Some(room) = Room::read(&self.home, &from.id) {
            room.keep(&self.home, &id)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        }
        for body in first.into_iter().skip(there.len().saturating_sub(1)) {
            writer.append(body)?;
        }
        Ok(())
    }
}
