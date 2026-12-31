//! Sessions that a session starts. A child is opened with what its parent has: the folder, the
//! harness, the account and the container. Its parent leads it, and what it answers is said to
//! its parent here, once, whichever of the two was at work at that moment.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::watch;

use super::{Given, Open, Sessions, Settled, locked};
use crate::model::api::{ApiError, Reply};
use crate::native::team::{self, Brief, Start};
use crate::session::container::Room;
use crate::session::event::{Author, Body, Listed, Opened};
use crate::session::ids::{AskId, SessionId};
use crate::session::list::{Added, ListChange};
use crate::session::log::{self, Writer};
use crate::session::order::What;
use crate::session::reading::{Glance, TITLE, live};

/// The first child on a model is let go ahead this long at most: once its reply begins, the others
/// find what all of them start with in the provider's cache.
const AHEAD: Duration = Duration::from_secs(15);
/// How long a child may take to take an order: a container of its own may have to start.
const TAKEN: Duration = Duration::from_secs(50);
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

/// What it is called by who starts it: no option, so it is not checked as one.
pub(super) fn titled(title: String) -> Body {
    Body::Set {
        values: BTreeMap::from([(TITLE.to_owned(), title.into())]),
    }
}

impl Sessions {
    pub(super) fn opened(&self, id: &SessionId) -> Result<Opened, ApiError> {
        Ok(log::ends(&log::dir_of(&self.home, id)?, 0)?.0)
    }

    /// Open a child of `parent`, on the word of the parent's worker.
    pub(super) async fn open_child(
        self: &Arc<Self>,
        parent: &SessionId,
        mut start: Start,
    ) -> Reply {
        let (of, asked) = (parent.clone(), start.clone());
        let (from, placed) = self.beside(move |all| all.place(&of, &asked)).await?;
        start.brief.up_to.clone_from(&placed.up_to);
        self.let_the_first_go(parent, &start.id, &placed.tier).await;
        self.beside(move |all| all.open_placed(from, start, &placed))
            .await
    }

    async fn let_the_first_go(&self, parent: &SessionId, child: &SessionId, tier: &str) {
        let ahead = {
            let mut first = locked(&self.first);
            first.retain(|one| one.at.elapsed() < CACHED);
            let found = first
                .iter()
                .find(|one| one.parent == *parent && one.tier == tier);
            if let Some(one) = found {
                Some(one.spoke.clone())
            } else {
                first.push(First {
                    parent: parent.clone(),
                    tier: tier.to_owned(),
                    at: Instant::now(),
                    spoke: self.line(child).spoke.subscribe(),
                });
                None
            }
        };
        if let Some(mut ahead) = ahead {
            let _ = tokio::time::timeout(AHEAD, ahead.wait_for(|spoke| *spoke)).await;
        }
    }

    /// What `parent` orders a child of its own.
    pub(super) async fn order_child(
        self: &Arc<Self>,
        parent: &SessionId,
        child: &SessionId,
        given: Given,
    ) -> Result<Settled, ApiError> {
        let (of, id) = (parent.clone(), child.clone());
        let given = self
            .beside(move |all| all.for_child(&of, &id, given))
            .await?;
        let by = Author::Session {
            session: parent.clone(),
        };
        let taken = self.order_within(TAKEN, child, by, given).await?;
        taken.ok_or_else(|| {
            ApiError::internal("its process does not start; it gets this once it does")
        })
    }

    /// The order as the child is to have it.
    fn for_child(
        &self,
        parent: &SessionId,
        child: &SessionId,
        mut given: Given,
    ) -> Result<Given, ApiError> {
        if self.opened(child)?.parent.as_ref() != Some(parent) {
            return Err(ApiError::not_found(format!("There is no child {child}.")));
        }
        if let What::Answer { ask, value } = &mut given.what {
            *value = self.decided(child, ask, value)?;
        }
        Ok(given)
    }

    /// What a parent's words answer to the question `ask` of its child. A permission is not its to
    /// give, whatever it was told: only a person does.
    fn decided(&self, child: &SessionId, ask: &AskId, words: &Value) -> Result<Value, ApiError> {
        let events = log::read(&self.home, child, 0)?;
        let glance = Glance::of(live(&events));
        let Some(open) = glance.ask(ask) else {
            return Err(ApiError::invalid("that question is answered already"));
        };
        if !team::is_for_a_session(open) {
            return Err(ApiError::invalid("only the user can answer that"));
        }
        words
            .as_str()
            .and_then(|words| open.answer_in_words(words))
            .ok_or_else(|| ApiError::invalid("that does not answer the question"))
    }

    pub(super) fn is_child(&self, id: &SessionId) -> bool {
        self.opened(id).is_ok_and(|opened| opened.parent.is_some())
    }

    /// A session as it begins: a child under its lead, in whose conversation it is.
    pub(super) fn born(
        &self,
        id: &SessionId,
        born: Option<(SessionId, Brief, Added)>,
        harness: &str,
        cwd: PathBuf,
    ) -> Result<Opened, ApiError> {
        let opened = Opened::here(id.clone(), harness, cwd);
        let Some((parent, ..)) = born else {
            return Ok(opened);
        };
        Ok(Opened {
            room: self.opened(&parent)?.room,
            root: parent.clone(),
            parent: Some(parent),
            ..opened
        })
    }

    /// Write down what a session starts with, and the container that it works in.
    pub(super) fn begins(
        &self,
        id: &SessionId,
        mut log: Writer,
        works_in: Option<&Room>,
        first: Vec<Body>,
    ) -> Result<(), ApiError> {
        if let Some(room) = works_in {
            room.keep(&self.home, id)?;
        }
        for body in first {
            log.append(body)?;
        }
        Ok(())
    }

    /// The first facts of a log. A child's work is the first item of its list.
    pub(super) fn first_facts(open: &mut Open) -> Vec<Body> {
        let mut first: Vec<Body> = Vec::new();
        if let Some((parent, brief, item)) = &open.born {
            first.push(brief.told(item));
            first.push(Body::Listed(Listed {
                item: "i1".into(),
                change: ListChange::Add(item.clone()),
                by: Some(Author::Session {
                    session: parent.clone(),
                }),
                heard: None,
            }));
        }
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
    use crate::wire::made::Fed;

    #[test]
    fn a_parent_decides_what_a_session_may_and_leaves_leave_and_secrets_to_the_user() {
        use crate::session::ask::{Ask, Field, FieldKind, Grant, Scope, Stops, Want};
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new(
            Home::at(dir.path()),
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_, _| Box::pin(async { Ok(()) })),
            Box::new(|_| {}),
        );
        let opened = crate::session::log::testkit::opened("k");
        let mut log = log::Writer::open(&sessions.home, opened).unwrap();
        let form = |is| Want::Form {
            fields: vec![Field {
                key: "answer".into(),
                label: "Which?".into(),
                is,
                required: true,
                now: None,
                help: String::new(),
            }],
        };
        let grant = Grant {
            label: "Allow once".into(),
            what: "git push".into(),
            scope: Scope::Once,
        };
        for (id, want) in [
            ("text", form(FieldKind::Text { lines: 1 })),
            ("secret", form(FieldKind::Secret)),
            (
                "leave",
                Want::Permit {
                    grants: vec![grant],
                },
            ),
        ] {
            let ask = Ask {
                id: id.into(),
                from: "k".into(),
                about: None,
                title: "Which?".into(),
                why: vec![],
                want,
                recommended: None,
                undoable: false,
                stops: Stops::All,
                until_ms: None,
            };
            log.append(Body::Asked(ask)).unwrap();
        }
        let decided = |ask: &str, words: Value| sessions.decided(&"k".into(), &ask.into(), &words);
        let words = || Value::from("so");
        assert_eq!(
            decided("text", words()).unwrap(),
            serde_json::json!({ "answer": "so" })
        );
        for ask in ["secret", "leave"] {
            for words in [words(), serde_json::json!({ "allow": 0 })] {
                let why = decided(ask, words).unwrap_err();
                assert!(why.message.contains("only the user"), "{ask}: {why:?}");
            }
        }
        assert!(decided("other", words()).is_err());
    }

    #[tokio::test]
    async fn the_first_child_on_a_model_goes_ahead_until_it_speaks() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(Sessions::new(
            Home::at(dir.path()),
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_, _| Box::pin(async { Ok(()) })),
            Box::new(|_| {}),
        ));
        let goes = async |child: &str, tier: &str| {
            let (parent, child) = ("p".into(), child.into());
            let first = sessions.let_the_first_go(&parent, &child, tier);
            tokio::time::timeout(Duration::from_millis(200), first)
                .await
                .is_ok()
        };
        assert!(goes("a", "T4").await);
        assert!(goes("b", "T3").await, "another model");
        assert!(!goes("c", "T4").await, "a has said nothing yet");
        let word = br#"{ "item": "r", "kind": "text", "text": "Yes" }"#;
        let fed = Fed {
            seq: 3,
            live: vec![word.as_slice().into()],
            ..Fed::default()
        };
        sessions.feed(&"a".into(), fed);
        assert!(goes("d", "T4").await);
    }

    #[tokio::test]
    async fn lists_are_told_of_another_question_and_not_of_the_same_one_again() {
        let dir = tempfile::tempdir().unwrap();
        let told = Arc::new(std::sync::Mutex::new(0));
        let count = Arc::clone(&told);
        let sessions = Arc::new(Sessions::new(
            Home::at(dir.path()),
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_, _| Box::pin(async { Ok(()) })),
            Box::new(move |_| *count.lock().unwrap() += 1),
        ));
        let one = ["q1"].as_slice();
        for (asks, times) in [(one, 1), (one, 1), (&["q1", "q2"], 2), (&[], 3)] {
            let fed = Fed {
                seq: 1,
                state: Some("working".into()),
                asks: asks.iter().map(|&ask| ask.to_owned()).collect(),
                ..Fed::default()
            };
            sessions.feed(&"a".into(), fed);
            assert_eq!(*told.lock().unwrap(), times, "{asks:?}");
        }
    }
}
