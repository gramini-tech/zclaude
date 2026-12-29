//! What the daemon has once for all sessions: the person's logins to MCP servers, and language servers.

use std::sync::Arc;

use serde_json::Value;

use super::Sessions;
use super::http::{off, read};
use crate::accounts::servers;
use crate::model::api::ApiError;
use crate::native::code::Question;
use crate::session::ids::SessionId;
use crate::session::log;

impl Sessions {
    /// Do one step of a login, off the threads that serve.
    pub async fn signs_in(self: &Arc<Self>, step: Value) -> Result<Value, ApiError> {
        let step = read(step)?;
        let sessions = Arc::clone(self);
        off(move || servers::step(&sessions.home, &sessions.env, step)).await
    }

    /// What language servers say to a session's question.
    pub async fn knows_of_code(&self, id: SessionId, question: Value) -> Result<Value, ApiError> {
        let question: Question = read(question)?;
        let home = self.home.clone();
        let opened = off(move || Ok(log::ends(&log::dir_of(&home, &id)?, 0)?.0)).await?;
        Ok(self.code.answer(&opened.cwd, question).await)
    }
}
