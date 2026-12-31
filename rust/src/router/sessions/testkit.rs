//! The daemon's sessions with every worker on a thread, so that a test is one process.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use futures_util::future::BoxFuture;

use super::{Sessions, locked};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ids::SessionId;
use crate::session::worker::{self, Dial};

/// When the session's worker was started last.
#[must_use]
pub fn began(sessions: &Sessions, id: &SessionId) -> Option<Instant> {
    locked(&sessions.line(id).starts).began
}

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
    let spawn = move |id: SessionId, dial: Dial| -> BoxFuture<'static, std::io::Result<()>> {
        let dial = Dial {
            daemon: daemon.clone(),
            idle_ms: Some(300),
            ..dial
        };
        let (at, person, program) = (at.clone(), person.clone(), program.clone());
        let work = move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?
                .block_on(worker::work(&at, &id, person, dial, program, None))
                .map_err(std::io::Error::other)
        };
        // Like the process that it stands for, it has a runtime of its own, and the end of this one
        // does not wait for it.
        let (done, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || done.send(work()));
        Box::pin(async move { ended.await.unwrap_or(Ok(())) })
    };
    Arc::new(Sessions::new(
        home,
        env,
        key.to_owned(),
        Box::new(spawn),
        Box::new(changed),
    ))
}
