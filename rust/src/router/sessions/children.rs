//! Sessions that a session starts. A child is opened with what its parent has: the folder, the
//! harness, the account and the container. Its parent leads it, and what it answers is said to
//! its parent here, once, whichever of the two was at work at that moment.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use super::{Given, Open, Sessions, answer_of, locked};
use crate::model::api::{ApiError, Reply};
use crate::native::team::{self, Start};
use crate::session::container::{NONE, Room};
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::ids::{OrderId, SessionId};
use crate::session::log;
use crate::session::order::What;
use crate::session::reading::{Glance, live};

/// The first child on a model is let go ahead this long at most: once its reply begins, the others
/// find what all of them start with in the provider's cache.
const AHEAD: Duration = Duration::from_secs(15);
/// So long that cache lasts at least.
const CACHED: Duration = Duration::from_mins(5);

/// A child that went first.
pub(super) struct First {
    parent: SessionId,
    tier: String,
    at: Instant,
    /// Whether words of its reply have come.
    spoke: watch::Receiver<bool>,
}

impl Sessions {
    pub(super) fn opened(&self, id: &SessionId) -> Result<Opened, ApiError> {
        Ok(log::ends(&log::dir_of(&self.home, id)?, 0)?.0)
    }

    /// Open a child of `parent`, on the word of the parent's worker.
    pub async fn open_child(self: &Arc<Self>, parent: &SessionId, start: Start) -> Reply {
        let from = self.opened(parent)?;
        if from.parent.is_some() {
            return Err(ApiError::invalid("a child starts no children"));
        }
        self.let_the_first_go(parent, &start).await;
        let sessions = Arc::clone(self);
        super::http::off(move || {
            sessions.open(Open {
                id: start.id,
                cwd: from.cwd,
                from: None,
                harness: Some(from.harness),
                profile: from.profile,
                tier: Some(start.tier),
                room: Room::read(&sessions.home, &from.id),
                // Never one of its own where the parent has none.
                image: Some(from.image.unwrap_or_else(|| NONE.to_owned())),
                set: start.set.into_iter().collect(),
                born: Some((from.id, start.brief)),
            })
        })
        .await
    }

    async fn let_the_first_go(&self, parent: &SessionId, start: &Start) {
        let ahead = {
            let mut first = locked(&self.first);
            first.retain(|one| one.at.elapsed() < CACHED);
            let found = first
                .iter()
                .find(|one| one.parent == *parent && one.tier == start.tier);
            if let Some(one) = found {
                Some(one.spoke.clone())
            } else {
                first.push(First {
                    parent: parent.clone(),
                    tier: start.tier.clone(),
                    at: Instant::now(),
                    spoke: self.line(&start.id).spoke.subscribe(),
                });
                None
            }
        };
        if let Some(mut ahead) = ahead {
            let _ = tokio::time::timeout(AHEAD, ahead.wait_for(|spoke| *spoke)).await;
        }
    }

    /// What `parent` says to a child of its own.
    pub async fn order_child(
        self: &Arc<Self>,
        parent: &SessionId,
        child: &SessionId,
        given: Given,
    ) -> Reply {
        if self.opened(child)?.parent.as_ref() != Some(parent) {
            return Err(ApiError::not_found(format!("There is no child {child}.")));
        }
        if !matches!(given.what, What::Say { .. } | What::Stop) {
            return Err(ApiError::invalid(
                "a child is only told something, or stopped",
            ));
        }
        let by = Author::Session {
            session: parent.clone(),
        };
        answer_of(self.order(child, by, given).await?)
    }

    /// Say to a child's parent what the child answered, if it has and the parent waits for it.
    /// Called whenever that may have come true: the answer has the number of the turn's end, so
    /// the parent hears it once.
    pub(super) fn report(self: &Arc<Self>, child: &SessionId) {
        if let Err(error) = self.try_report(child) {
            tracing::error!(session = %child, %error, "its answer was not passed on");
        }
    }

    fn try_report(self: &Arc<Self>, child: &SessionId) -> Result<(), log::LogError> {
        let opened = log::ends(&log::dir_of(&self.home, child)?, 0)?.0;
        let Some(parent) = &opened.parent else {
            return Ok(());
        };
        let events = log::read(&self.home, child, 0)?;
        let Some(answer) = team::answer(&opened, &live(&events)) else {
            return Ok(());
        };
        let theirs = log::read(&self.home, parent, 0)?;
        let glance = Glance::of(live(&theirs));
        let waits = glance.children().get(child).is_some_and(|c| c.at_work);
        let has_it =
            |event: &Event| matches!(&event.body, Body::Said { id, .. } if *id == answer.id);
        if !waits || theirs.iter().any(has_it) {
            return Ok(());
        }
        let given = Given {
            id: OrderId(answer.id.0),
            at: String::new(),
            what: What::Say {
                content: answer.content,
            },
        };
        let by = Author::Session {
            session: child.clone(),
        };
        let line = self.line(parent);
        // Nobody waits to hear that it was taken; the order stays until it is.
        if line.leave(by, given) {
            tracing::info!(session = %child, %parent, "has answered");
            self.ensure_worker(parent, &line);
        }
        Ok(())
    }

    /// The same beside everything else, since it reads two logs.
    pub(super) fn report_soon(self: &Arc<Self>, child: &SessionId) {
        let (sessions, child) = (Arc::clone(self), child.clone());
        std::thread::spawn(move || sessions.report(&child));
    }

    pub(super) fn is_child(&self, id: &SessionId) -> bool {
        self.opened(id).is_ok_and(|opened| opened.parent.is_some())
    }

    /// The first facts of a log.
    pub(super) fn first_facts(open: &mut Open) -> Vec<Body> {
        let mut first: Vec<Body> = Vec::new();
        first.extend(open.born.as_ref().map(|(_, brief)| brief.told()));
        if !open.set.is_empty() {
            first.push(Body::Set {
                values: std::mem::take(&mut open.set),
            });
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;
    use crate::model::paths::Home;
    use crate::native::team::Brief;
    use crate::session::worker::Feed;

    fn start(id: &str, tier: &str) -> Start {
        Start {
            id: id.into(),
            tier: tier.into(),
            set: serde_json::Map::new(),
            brief: Brief {
                outcome: String::new(),
                evidence: String::new(),
                paths: vec![],
                role: None,
            },
        }
    }

    #[tokio::test]
    async fn the_first_child_on_a_model_goes_ahead_until_it_speaks() {
        let dir = tempfile::tempdir().unwrap();
        let spawn = Box::new(|_: &SessionId, _: &super::super::Dial| Ok(()));
        let sessions = Arc::new(Sessions::new(
            Home::at(dir.path()),
            Env::from_pairs([]),
            "key".into(),
            spawn,
            Box::new(|_| {}),
        ));
        let goes = async |start: Start| {
            let parent = "p".into();
            let first = sessions.let_the_first_go(&parent, &start);
            tokio::time::timeout(Duration::from_millis(200), first)
                .await
                .is_ok()
        };
        assert!(goes(start("a", "T4")).await);
        assert!(goes(start("b", "T3")).await, "another model");
        assert!(!goes(start("c", "T4")).await, "a has said nothing yet");
        let word = serde_json::from_value(serde_json::json!({
            "live": [{ "item": "r", "kind": "text", "text": "Yes" }], "seq": 3
        }));
        let feed: Feed = word.unwrap();
        sessions.feed(&"a".into(), feed);
        assert!(goes(start("d", "T4")).await);
    }

    #[test]
    fn lists_are_told_of_another_question_and_not_of_the_same_one_again() {
        let dir = tempfile::tempdir().unwrap();
        let told = Arc::new(std::sync::Mutex::new(0));
        let count = Arc::clone(&told);
        let sessions = Arc::new(Sessions::new(
            Home::at(dir.path()),
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_: &SessionId, _: &super::super::Dial| Ok(())),
            Box::new(move |_| *count.lock().unwrap() += 1),
        ));
        let one = ["q1"].as_slice();
        for (asks, times) in [(one, 1), (one, 1), (&["q1", "q2"], 2), (&[], 3)] {
            let feed = serde_json::json!({ "seq": 1, "state": "working", "asks": asks });
            sessions.feed(&"a".into(), serde_json::from_value(feed).unwrap());
            assert_eq!(*told.lock().unwrap(), times, "{asks:?}");
        }
    }
}
