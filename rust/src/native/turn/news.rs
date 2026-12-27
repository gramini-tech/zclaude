//! What a model is told before a request: what has changed since the last one, what the person
//! attached, and which children have not heard what the person says.

use std::sync::Arc;

use serde_json::Value;

use super::Loop;
use crate::native::boot::Boot;
use crate::native::facts::{self, Here, Sources};
use crate::native::tools::Cx;
use crate::native::{prompt, team};
use crate::session::block::Block;
use crate::session::event::Body;
use crate::session::ids::ItemId;
use crate::session::log::LogError;
use crate::session::reading::live;

type Prompt = (ItemId, Vec<Block>);

impl Loop {
    /// Tell what is new before a request.
    pub(super) async fn tell_facts(&mut self) -> Result<(), LogError> {
        let unread: Vec<Prompt> = std::mem::take(&mut self.unread).into_values().collect();
        let unheard = if unread.is_empty() {
            None
        } else {
            self.unheard()?
        };
        let (boot, cx) = (Arc::clone(&self.boot), self.cx.clone());
        let (served, ran) = (self.served.clone(), std::mem::take(&mut self.ran));
        let used = self.room().map(|room| self.size() * 100 / room.max(1));
        let told = self.window.told().clone();
        let news = tokio::task::spawn_blocking(move || {
            let now = reread(&boot, &cx);
            let given = unread.iter();
            let given: Vec<Body> = given
                .flat_map(|(id, said)| prompt::attached(id, said, &now.skills, &cx))
                .collect();
            let here = Here {
                boot: &boot,
                cx: &cx,
                served: served.as_ref(),
                used,
                ran,
                now,
            };
            let mut news = facts::news(&told, &here);
            news.extend(given);
            news
        });
        let news = news.await.unwrap_or_else(|error| {
            tracing::error!(%error, "what is new was not told");
            vec![]
        });
        for body in news.into_iter().chain(unheard) {
            self.journal.append(body)?;
        }
        self.catch_up()
    }

    /// Name the children at work when the person has said something: they have not heard it.
    fn unheard(&self) -> Result<Option<Body>, LogError> {
        if self.journal.children_at_work().is_empty() {
            return Ok(None);
        }
        let events = self.journal.events()?;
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

/// The sources as they are now; what the tools know of skills and roles follows them.
fn reread(boot: &Boot, cx: &Cx) -> Sources {
    let now = Sources::read(boot);
    cx.more.set_skills(now.skills.clone());
    cx.more.set_roles(now.roles.clone());
    now
}
