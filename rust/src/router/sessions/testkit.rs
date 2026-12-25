//! The daemon's sessions with every worker on a thread, so that a test is one process.

use std::path::PathBuf;
use std::sync::Arc;

use super::Sessions;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ids::SessionId;
use crate::session::worker::{self, Dial};

/// Workers that dial `daemon`, see `env` as the person's variables, and find this program at
/// `program`.
#[must_use]
pub fn on_threads(
    home: Home,
    daemon: String,
    env: Env,
    program: PathBuf,
    key: &str,
    changed: impl Fn(serde_json::Value) + Send + Sync + 'static,
) -> Arc<Sessions> {
    let (at, person) = (home.clone(), env.clone());
    let spawn = move |id: &SessionId, dial: &Dial| {
        let dial = Dial {
            daemon: daemon.clone(),
            idle_ms: Some(300),
            ..dial.clone()
        };
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?
            .block_on(worker::work(
                &at,
                id,
                person.clone(),
                dial,
                program.clone(),
                None,
            ))
            .map_err(std::io::Error::other)
    };
    Arc::new(Sessions::new(
        home,
        env,
        key.to_owned(),
        Box::new(spawn),
        Box::new(changed),
    ))
}
