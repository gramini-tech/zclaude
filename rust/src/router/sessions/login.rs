//! The person's logins to MCP servers, for the sessions that use them.

use std::sync::Arc;

use serde_json::Value;

use super::Sessions;
use super::http::{off, read};
use crate::accounts::servers;
use crate::model::api::ApiError;

impl Sessions {
    /// Do one step of a login, off the threads that serve.
    pub async fn signs_in(self: &Arc<Self>, step: Value) -> Result<Value, ApiError> {
        let step = read(step)?;
        let sessions = Arc::clone(self);
        off(move || servers::step(&sessions.home, &sessions.env, step)).await
    }
}
