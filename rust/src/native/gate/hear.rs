//! What hooks say at the moments of a session, and where it goes.

use std::sync::PoisonError;

use futures_util::future::OptionFuture;
use serde_json::Value;

use super::Gate;
use super::hooks::{Heard, Moment};
use crate::native::facts;
use crate::native::tools::Cx;

impl Gate {
    /// Why a hook wants the turn to end, once.
    pub fn take_halt(&self) -> Option<String> {
        let mut halted = self.halted.lock().unwrap_or_else(PoisonError::into_inner);
        halted.take()
    }

    /// Run the hooks for a moment that is no call.
    pub async fn moment(&self, event: &str, subject: &str, more: &Value, cx: &Cx) -> Heard {
        let heard = (self.laws().hooks)
            .fire(Moment::of(event, subject, more), cx)
            .await;
        self.halt(&heard);
        heard
    }

    /// [`Self::moment`], and what the hooks add for the model is told. `about` is put together only
    /// where somebody listens.
    pub async fn told(
        &self,
        event: &str,
        subject: &str,
        about: impl FnOnce() -> Value,
        cx: &Cx,
    ) -> Heard {
        let listens = self.laws().hooks.listen(event);
        let heard = listens.then_some(async {
            let about = about();
            self.moment(event, subject, &about, cx).await
        });
        let heard = OptionFuture::from(heard).await.unwrap_or_default();
        self.pass_on(&heard, cx);
        heard
    }

    fn halt(&self, heard: &Heard) {
        if let Some(why) = &heard.halt {
            let mut halted = self.halted.lock().unwrap_or_else(PoisonError::into_inner);
            *halted = Some(why.clone());
        }
    }

    /// Tell the model and the person what hooks said besides their decision.
    pub fn pass_on(&self, heard: &Heard, cx: &Cx) {
        self.halt(heard);
        for text in &heard.context {
            let told = facts::tell("hook", Value::Null, text.clone(), None);
            if let Err(error) = cx.journal.append(told) {
                tracing::warn!(%error, "what a hook said is lost");
            }
        }
    }
}
