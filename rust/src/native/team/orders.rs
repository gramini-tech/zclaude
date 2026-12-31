//! What a session tells its children: to begin, to stop, and all that comes between.

use std::sync::Arc;

use serde_json::{Value, json};

use super::way::ELSE;
use super::{Start, Team};
use crate::session::block::Block;
use crate::session::daemon::Asking;
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::order::What;
use crate::session::wired::{asked, outcome_of, packed, unpacked};
use crate::wire::made::{NewChild, down, up};

/// What comes of a command, however long it takes.
#[derive(Debug)]
pub struct Coming(Asking);

impl Coming {
    pub async fn shown(&mut self) -> Result<Vec<Block>, String> {
        shown(self.0.answer().await)
    }
}

/// What came of an order.
fn shown(answer: Option<down::Is>) -> Result<Vec<Block>, String> {
    let Some(down::Is::Outcome(outcome)) = answer else {
        return Err(ELSE.to_owned());
    };
    let done = outcome_of(&outcome);
    done.map(|done| done.shown).map_err(|why| why.to_string())
}

impl Team {
    /// Open a child and give it its first words; where the router placed it.
    pub async fn start(&self, start: &Start, words: &str) -> Result<Value, String> {
        let id = OrderId::fresh().0;
        let child = up::Is::Child(NewChild {
            id: id.clone(),
            brief: packed(start),
        });
        let down::Is::Started(started) = self.asks(id, child).await? else {
            return Err(ELSE.to_owned());
        };
        if let Some(why) = started.refused {
            return Err(why);
        }
        let opened = unpacked(&started.said);
        let mut opened: Value = opened.map_err(|why| why.to_string())?;
        self.say(&start.id, words).await?;
        Ok(opened
            .get_mut("placed")
            .map(Value::take)
            .unwrap_or_default())
    }

    pub async fn say(&self, child: &SessionId, words: &str) -> Result<(), String> {
        let content = vec![Block::text(words)];
        self.order(child, &What::Say { content }).await
    }

    /// Stop children that nobody waits for any more, without waiting for that either.
    pub fn dismiss(self: &Arc<Self>, children: Vec<SessionId>) {
        for child in children {
            let team = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(why) = team.stop(&child).await {
                    tracing::warn!(%child, why, "a child was not stopped");
                }
            });
        }
    }

    pub async fn stop(&self, child: &SessionId) -> Result<(), String> {
        self.order(child, &What::Stop).await
    }

    /// Answer what a child asked, in words.
    pub async fn answer(&self, child: &SessionId, ask: &AskId, words: &str) -> Result<(), String> {
        let answer = What::Answer {
            ask: ask.clone(),
            value: json!(words),
        };
        self.order(child, &answer).await
    }

    /// Have the daemon give an order to a child.
    pub async fn order(&self, child: &SessionId, what: &What) -> Result<(), String> {
        let id = OrderId::fresh();
        let order = up::Is::Order(asked(child, &id, what));
        let answer = self.asks(id.0, order).await?;
        shown(Some(answer)).map(drop)
    }

    /// Have a child do something of which there may be much to show, later.
    pub fn command(&self, child: &SessionId, id: &OrderId, what: &What) -> Result<Coming, String> {
        let order = up::Is::Order(asked(child, id, what));
        self.begins(id.0.clone(), order).map(Coming)
    }
}
