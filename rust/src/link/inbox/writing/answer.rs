//! The answer to a question, as a post.

use super::{Given, wrong};
use crate::inbox::chat::Chat;
use crate::inbox::post::{Post, PostId, What};
use crate::link::inbox::calls::one;
use crate::model::api::ApiError;
use crate::session::ask::Ask;

/// A post is copied to every machine of the fleet and into its Drive.
const SECRET: &str = "It asks for something secret, which does not go into the inbox. Answer it at the session itself.";

impl Given {
    /// What is answered to `ask`.
    fn value(&self, ask: &Ask) -> Result<serde_json::Value, ApiError> {
        let words = self.text.as_deref();
        let words = words.and_then(|words| ask.answer_in_words(words));
        let value = self.value.clone().or(words);
        let value = value.ok_or_else(|| wrong("Give the answer as `value`."))?;
        ask.check(&value).map_err(|why| wrong(&why))?;
        let is_secret = ask.loggable(&value) != value;
        (!is_secret).then_some(value).ok_or_else(|| wrong(SECRET))
    }

    pub(super) fn answer(self, chat: &Chat, of: &PostId) -> Result<Post, ApiError> {
        let asked = one(chat, of)?;
        let What::Interrupt { interrupt } = &asked.what else {
            return Err(wrong("That is no question."));
        };
        let ask = chat.room(&asked.room, |room| room.ask(&interrupt.id));
        let ask = ask.flatten();
        let ask = ask.ok_or_else(|| wrong("This version cannot answer that kind of question."))?;
        let value = self.value(&ask)?;
        let what = What::Resume {
            interrupt_id: interrupt.id.clone(),
            say: ask.say(&value),
            payload: value,
            assumed: false,
        };
        Ok(Post {
            thread: Some(asked.thread.unwrap_or(asked.id)),
            ..self.post(self.id()?, asked.room, what)
        })
    }
}
