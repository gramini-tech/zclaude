//! What a model is told before a request: what has changed since the last one, what the person
//! attached, and which children have not heard what the person says.

use std::sync::Arc;

use serde_json::Value;

use super::Loop;
use crate::model::pool::begin;
use crate::native::boot::Boot;
use crate::native::facts::{self, Here, Sources};
use crate::native::tools::Cx;
use crate::native::{commands, house, prompt, team};
use crate::session::block::{Block, say_all};
use crate::session::event::Body;
use crate::session::fleet::Around;
use crate::session::ids::ItemId;
use crate::session::log::LogError;
use crate::session::reading::live;

pub(super) type Prompt = (ItemId, Vec<Block>);

/// Something that was said and that no request has read yet.
#[derive(Clone)]
pub(super) struct Unread {
    pub prompt: Prompt,
    /// The person said it, and not whoever leads.
    pub is_persons: bool,
}

impl Loop {
    /// The house remembers what the person says is to stand.
    pub(super) async fn house_hears(&self) {
        // A child's words are another session's.
        if self.journal.opened().parent.is_some() {
            return;
        }
        for unread in self.unread.values() {
            let said = say_all(&unread.prompt.1);
            house::hears(said, &self.boot.places, &self.env).await;
        }
    }

    /// Tell what is new before a request.
    pub(super) async fn tell_facts(&mut self) -> Result<(), LogError> {
        let unread = self.take_unread();
        let unheard = self.unheard(&unread).await?;
        let (boot, cx) = (Arc::clone(&self.boot), self.cx.clone());
        let (served, ran) = (self.served.clone(), std::mem::take(&mut self.ran));
        let (used, within) = (self.used(), self.chosen.within);
        let guide = self.guide();
        let told = self.window.told().clone();
        let (now, machines) = read_now(&boot, &cx).await;
        let given = prompt::attached_to_all(&unread, &now.skills, &cx).await;
        let news = begin(move || {
            let here = Here {
                boot: &boot,
                cx: &cx,
                guide,
                served: served.as_ref(),
                used,
                within,
                ran,
                now,
                machines,
            };
            facts::news(&told, &here)
        });
        let news = news.await.unwrap_or_else(|error| {
            tracing::error!(%error, "what is new was not told");
            vec![]
        });
        self.tell_run().await?;
        self.says_all(news.into_iter().chain(given).chain(unheard))?;
        self.begins_plan(&unread).await?;
        self.catch_up().await
    }

    /// Tell what others have run here since the last request.
    async fn tell_run(&mut self) -> Result<(), LogError> {
        if !std::mem::take(&mut self.has_run) {
            return Ok(());
        }
        let run = commands::untold(&self.cx).await;
        self.says_all(run.into_iter())
    }

    fn says_all(&self, news: impl Iterator<Item = Body>) -> Result<(), LogError> {
        for body in news {
            self.journal.append(body)?;
        }
        Ok(())
    }

    fn take_unread(&mut self) -> Vec<Prompt> {
        let unread = std::mem::take(&mut self.unread).into_values();
        unread.map(|one| one.prompt).collect()
    }

    /// How much of the window is used, in percent.
    fn used(&self) -> Option<u64> {
        self.room().map(|room| self.size() * 100 / room.max(1))
    }

    /// Name the children at work when the person has said something: they have not heard it.
    async fn unheard(&self, said: &[Prompt]) -> Result<Option<Body>, LogError> {
        if said.is_empty() || self.journal.children_at_work().is_empty() {
            return Ok(None);
        }
        let events = self.journal.history().await?;
        let names = team::at_work(&live(&events)).into_iter();
        let names: Vec<String> = names
            .map(|(id, outcome, _)| format!("{id} ({outcome})"))
            .collect();
        let text = format!(
            "At work, and not told of what the user says now: {}. `tell` it to those whose work it changes, in your words with what it means for them, or `stop` them.",
            names.join("; ")
        );
        Ok((!names.is_empty()).then(|| facts::tell("unheard", Value::Null, text, None)))
    }
}

/// What may have changed outside the session.
async fn read_now(boot: &Arc<Boot>, cx: &Cx) -> (Sources, Option<Around>) {
    let of = Arc::clone(boot);
    let sources = cx.blocking(move |cx| reread(&of, cx));
    tokio::join!(sources, machines(cx))
}

/// What is around it in the fleet, for a main agent: a child speaks with nobody but its lead.
async fn machines(cx: &Cx) -> Option<Around> {
    let own = cx.journal.opened();
    if own.parent.is_some() {
        return None;
    }
    cx.team.around(&own.id).await
}

/// The sources as they are now; what the tools know of skills and roles follows them.
fn reread(boot: &Boot, cx: &Cx) -> Sources {
    let now = Sources::read(boot);
    cx.more.skills.set(now.skills.clone());
    cx.more.roles.set(now.roles.clone());
    now
}
