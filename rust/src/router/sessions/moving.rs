//! A team's work goes on in a new session, on another harness, account or machine: because the one it
//! has is full, or down, or will not do it. The old session stays as it was.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

mod leaving;

use self::leaving::going;
pub use self::leaving::{Leaving, elsewhere};
use super::Sessions;
use crate::harness::{self, Place};
use crate::model::api::{ApiError, Reply};
use crate::session::container::Room;
use crate::session::event::{Body, Opened};
use crate::session::ids::SessionId;
use crate::session::log::{self, Writer};
use crate::session::options::{self};

/// What a surface sends to move a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Move {
    /// The new session, chosen by the sender: the same twice is one move.
    pub id: SessionId,
    #[serde(default)]
    pub at: String,
    /// The machine that it goes to, by its id or name; without it, this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub harness: Option<String>,
    pub profile: Option<String>,
    pub tier: Option<String>,
}

impl Sessions {
    /// Have the session's work go on here in another one.
    pub async fn go_elsewhere(self: &Arc<Self>, from: &SessionId, to: Move) -> Reply {
        if to.to.is_some() {
            return Err(ApiError::invalid(
                "This machine is in no fleet, so there is no other to go to.",
            ));
        }
        let (old, wanted) = (from.clone(), to.clone());
        let going = self
            .beside(move |all| {
                let (opened, events) = all.whole(&old)?;
                all.opened_for(&opened, None, &wanted)?;
                Ok::<_, ApiError>(going(&opened, &events, &wanted))
            })
            .await?;
        let leaving = self.left(from, going, &to.at).await?;
        let room = Room::read(&self.home, from);
        self.arrives(leaving, to, room).await
    }

    /// Whether the work of `old` could go on here as `to` says.
    pub fn could_arrive(&self, old: &Opened, to: &Move) -> Result<(), ApiError> {
        self.opened_for(old, None, to).map(drop)
    }

    /// Go on here with what another session left, in the container `room`.
    pub async fn arrives(
        self: &Arc<Self>,
        leaving: Leaving,
        to: Move,
        room: Option<Room>,
    ) -> Reply {
        let (id, goes_on) = (to.id.clone(), leaving.goes_on);
        let shown = self.beside(move |all| {
            let opened = all.opened_for(&leaving.old, leaving.tier, &to)?;
            all.begin(opened, leaving.first, room.as_ref())?;
            all.show(&to.id)
        });
        let shown = shown.await?;
        (self.changed)(json!({ "kind": "session", "id": id }));
        if goes_on {
            self.want_worker(&id, &self.line(&id)).await;
        }
        Ok(shown)
    }

    /// What opens the new session. Refused before anything is stopped when it could not work.
    fn opened_for(&self, old: &Opened, had: Option<String>, to: &Move) -> Result<Opened, ApiError> {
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
            tier: to.tier.clone().or(had),
            ..old.again(to.id.clone(), known.id())
        })
    }

    /// Write the new session's first events. One that was begun before gets those it lacks.
    fn begin(&self, opened: Opened, first: Vec<Body>, room: Option<&Room>) -> Result<(), ApiError> {
        let id = opened.id.clone();
        let moved_from = opened.moved_from.clone();
        let mut writer = match Writer::open(&self.home, opened) {
            Ok(writer) => writer,
            // It is at work already.
            Err(log::LogError::Held { .. }) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let there = writer.read()?;
        let begins = there.first().map(|event| &event.body);
        if !matches!(begins, Some(Body::Opened(begins)) if begins.moved_from == moved_from) {
            return Err(ApiError::conflict(format!("{id} is another session.")));
        }
        if let Some(room) = room {
            room.keep(&self.home, &id)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        }
        for body in first.into_iter().skip(there.len().saturating_sub(1)) {
            writer.append(body)?;
        }
        Ok(())
    }
}
